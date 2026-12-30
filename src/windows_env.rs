#![cfg(target_os = "windows")]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use winapi::shared::minwindef::{LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::{HWND, RECT};
use winapi::um::winuser::WNDPROC;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn expand_env_vars(input: &str) -> String {
    use winapi::um::processenv::ExpandEnvironmentStringsW;

    let wide_in = wide(OsStr::new(input));
    // SAFETY: `wide_in` is NUL-terminated UTF-16 and outlives both calls; the sizing probe
    // passes a null buffer (0 return handled); `buf` has exactly `needed` u16 slots, the
    // length handed to the write call, so the output cannot overrun it.
    unsafe {
        let needed = ExpandEnvironmentStringsW(wide_in.as_ptr(), std::ptr::null_mut(), 0);
        if needed == 0 {
            return input.to_string();
        }

        let mut buf: Vec<u16> = vec![0; needed as usize];
        let written = ExpandEnvironmentStringsW(wide_in.as_ptr(), buf.as_mut_ptr(), needed);
        if written == 0 {
            return input.to_string();
        }

        if let Some(last) = buf.last() {
            if *last == 0 {
                buf.pop();
            }
        }
        String::from_utf16_lossy(&buf)
    }
}

fn read_reg_string(
    hkey: winapi::shared::minwindef::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use winapi::shared::minwindef::DWORD;
    use winapi::um::winreg::{RegGetValueW, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};

    let subkey_w = wide(OsStr::new(subkey));
    let value_w = wide(OsStr::new(value));

    // SAFETY: both strings are NUL-terminated UTF-16 built by `wide`; `hkey` is a predefined
    // root or caller-opened key. The size query passes a null data pointer and checks its
    // status; `buf` holds `bytes/2 + 1` u16 for a `bytes`-byte value incl. NUL, and the same
    // `bytes` in/out count is passed to the writing call.
    unsafe {
        let mut data_type: DWORD = 0;
        let mut bytes: DWORD = 0;

        let status = RegGetValueW(
            hkey,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            &mut data_type,
            std::ptr::null_mut(),
            &mut bytes,
        );
        if status != 0 || bytes == 0 {
            return None;
        }

        let mut buf: Vec<u16> = vec![0; (bytes as usize / 2).saturating_add(1)];
        let status2 = RegGetValueW(
            hkey,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut bytes,
        );
        if status2 != 0 {
            return None;
        }

        while buf.last() == Some(&0) {
            buf.pop();
        }
        let s = String::from_utf16_lossy(&buf);
        let s = s.trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

fn split_path_list(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_matches('"').to_string())
        .collect()
}

fn normalize_path_key(p: &str) -> String {
    let mut s = p.trim().trim_matches('"').replace('/', "\\");
    while s.ends_with('\\') {
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn merge_path_lists(primary: &str, secondary: &str) -> String {
    use std::collections::HashSet;

    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();

    for entry in split_path_list(primary)
        .into_iter()
        .chain(split_path_list(secondary))
    {
        let key = normalize_path_key(&entry);
        if key.is_empty() {
            continue;
        }
        if seen.insert(key) {
            out.push(entry);
        }
    }

    out.join(";")
}

fn registry_effective_path() -> Option<String> {
    use winapi::um::winreg::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let user = read_reg_string(HKEY_CURRENT_USER, "Environment", "Path");
    let machine = read_reg_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    );

    let machine_expanded = machine.as_deref().map(expand_env_vars);
    let user_expanded = user.as_deref().map(expand_env_vars);

    match (machine_expanded, user_expanded) {
        (Some(m), Some(u)) => Some(format!("{};{}", m, u)),
        (Some(m), None) => Some(m),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    }
}

fn active_or_foreground_window() -> winapi::shared::windef::HWND {
    use winapi::um::winuser::{GetActiveWindow, GetForegroundWindow};

    // SAFETY: both are argument-free Win32 queries; no pointers. Either may return NULL, which
    // is propagated unchanged.
    unsafe {
        let active = GetActiveWindow();
        if !active.is_null() {
            active
        } else {
            GetForegroundWindow()
        }
    }
}

/// The main viewer HWND (0 until the wndproc guard is installed; cleared on removal). This is
/// the window every viewer-state query must target: the foreground window can be another app
/// or the Stash/Settings side window.
static MAIN_VIEWER_HWND: AtomicIsize = AtomicIsize::new(0);

/// The installed main viewer HWND, or `None` before the guard is installed (or after removal).
fn installed_viewer_hwnd() -> Option<HWND> {
    let hwnd = MAIN_VIEWER_HWND.load(Ordering::SeqCst);
    (hwnd != 0).then_some(hwnd as HWND)
}

pub fn main_viewer_hwnd() -> HWND {
    installed_viewer_hwnd().unwrap_or(std::ptr::null_mut())
}

/// Whether `hwnd` is the installed main viewer window.
fn is_main_viewer_window(hwnd: HWND) -> bool {
    installed_viewer_hwnd().is_some_and(|main_hwnd| main_hwnd == hwnd)
}

/// Pure target selection for `active_window_is_maximized`: the installed viewer HWND only.
fn viewer_maximized_target(installed: isize) -> Option<HWND> {
    (installed != 0).then_some(installed as HWND)
}

#[allow(dead_code)]
pub fn active_window_is_maximized() -> Option<bool> {
    use winapi::um::winuser::{IsWindow, IsZoomed};

    let hwnd = viewer_maximized_target(MAIN_VIEWER_HWND.load(Ordering::SeqCst))?;

    // SAFETY: `IsWindow`/`IsZoomed` are handle-only queries (fail-safe 0 on a stale or foreign
    // HWND); no pointers. The stored HWND may race with destruction, so `IsWindow` is checked
    // first and a dead handle yields `None`.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        Some(IsZoomed(hwnd) != 0)
    }
}

pub fn set_window_maximized(hwnd: HWND, maximize: bool) -> bool {
    use winapi::um::winuser::{IsWindow, ShowWindow, SW_MAXIMIZE, SW_RESTORE};

    if hwnd.is_null() {
        return false;
    }

    // SAFETY: `IsWindow` is a handle-only query; a stale HWND returns 0 instead of being used.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
    }

    // The display the window is on decides the maximize rectangle: the `WM_GETMINMAXINFO` guard
    // rewrites it to that display's `rcWork`, so a move staged beforehand is all this needs.
    let cmd = if maximize { SW_MAXIMIZE } else { SW_RESTORE };
    arm_fs_watch(1500);
    fs_trace("maximize", || {
        format!(
            "ShowWindow({}) zoomed={} rect={:?}",
            if maximize {
                "SW_MAXIMIZE"
            } else {
                "SW_RESTORE"
            },
            is_window_maximized(hwnd),
            window_rect(hwnd).map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)),
        )
    });
    // SAFETY: `ShowWindow` takes the already-`IsWindow`-checked HWND and an SW_* enum; no
    // pointers. On a handle destroyed in between it is a harmless no-op (returns 0).
    unsafe {
        ShowWindow(hwnd, cmd);
    }
    true
}

// ── Fullscreen transition trace (`RIV_FS_TRACE=1`) ────────────────────────────
//
// Reads back what a fullscreen toggle actually did to the window: rects in order, visibility
// and z-order, style bits, cover/placement events, on a ms clock. Appends to
// `<exe dir>/.tmp/fs-trace/state.log`; inert unless `RIV_FS_TRACE` is set.

/// Whether `RIV_FS_TRACE` is set (non-empty, not `0`); cached once per process.
pub fn fs_trace_enabled() -> bool {
    fs_trace_enabled_inner()
}

/// Whether the fullscreen toggle driver is enabled (`RIV_FS_AUTOTOGGLE`, cached once per
/// process; anything non-empty except `0`).
pub fn fs_autotoggle_requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("RIV_FS_AUTOTOGGLE")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "0"
            })
            .unwrap_or(false)
    })
}

fn fs_trace_enabled_inner() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("RIV_FS_TRACE")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "0"
            })
            .unwrap_or(false)
    })
}

/// Milliseconds on the trace clock (anchored at its first call, process-wide).
fn fs_trace_clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn fs_trace(tag: &str, message: impl FnOnce() -> String) {
    use std::io::Write;

    if !fs_trace_enabled() {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(".tmp").join("fs-trace")))
    else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("state.log"))
    {
        let _ = writeln!(file, "[{:>6} ms] {tag}: {}", fs_trace_clock_ms(), message());
    }
}

/// Deadline (trace-clock ms) of the current watch window; 0 = never armed. Not cleared on
/// expiry — `fs_watch_active` compares against the clock.
static FS_WATCH_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

/// Sets the watch deadline to `now + millis` (overwriting any earlier one); no-op unless the
/// trace is enabled.
pub fn arm_fs_watch(millis: u64) {
    if !fs_trace_enabled() {
        return;
    }
    FS_WATCH_UNTIL_MS.store(
        fs_trace_clock_ms().saturating_add(millis).max(1),
        Ordering::SeqCst,
    );
}

/// True while the sampler is inside its watch window. Polled every frame by the app loop: with
/// no trace the deadline stays 0, so this is one atomic load and no clock read.
pub fn fs_watch_active() -> bool {
    let until = FS_WATCH_UNTIL_MS.load(Ordering::SeqCst);
    until != 0 && fs_trace_clock_ms() < until
}

fn window_above(hwnd: HWND) -> String {
    use winapi::um::winuser::{GetClassNameW, GetWindow, GW_HWNDPREV};

    // SAFETY: handle-only calls; `buffer` is a live `[u16; 64]` and `GetClassNameW` writes at
    // most `buffer.len()` units, returning the copied count (checked > 0, <= 64) used to slice
    // it.
    unsafe {
        let above = GetWindow(hwnd, GW_HWNDPREV);
        if above.is_null() {
            return "none".to_string();
        }
        let mut buffer: [u16; 64] = [0; 64];
        let written = GetClassNameW(above, buffer.as_mut_ptr(), buffer.len() as i32);
        if written <= 0 {
            return "?".to_string();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

/// Everything the compositor is being asked to show for this window, on one line (`gone` when
/// `window_rect` fails).
fn window_state_line(hwnd: HWND) -> String {
    use winapi::um::winuser::{
        GetForegroundWindow, GetWindowLongPtrW, IsIconic, IsWindowVisible, IsZoomed, GWL_EXSTYLE,
        GWL_STYLE, WS_EX_TOPMOST, WS_THICKFRAME, WS_VISIBLE,
    };

    let Some(rect) = window_rect(hwnd) else {
        return "gone".to_string();
    };
    // SAFETY: handle/style queries take no pointers and fail safe on a dead HWND;
    // `window_rect` returned `Some(rect)` above, and `window_above` bounds its own buffer.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        format!(
            "rect=({},{}) {}x{} visible={} style_visible={} zoomed={} iconic={} topmost={} thick={} foreground={} above={}",
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            IsWindowVisible(hwnd) != 0,
            style & WS_VISIBLE as isize != 0,
            IsZoomed(hwnd) != 0,
            IsIconic(hwnd) != 0,
            exstyle & WS_EX_TOPMOST as isize != 0,
            style & WS_THICKFRAME as isize != 0,
            GetForegroundWindow() == hwnd,
            window_above(hwnd),
        )
    }
}

/// Sampler loop (own thread, 2 ms polls): logs `window_state_line` only when it changes. The
/// baseline is cleared while idle so the next armed watch logs its starting state.
fn fs_watch(hwnd: HWND) {
    let mut last = String::new();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(2));
        if !fs_watch_active() {
            last.clear();
            continue;
        }
        let state = window_state_line(hwnd);
        if state != last {
            fs_trace("state", || state.clone());
            last = state;
        }
    }
}

/// Spawns the detached `fs-watch` sampler thread once per process; no-op when the trace is off
/// or `hwnd` is null.
pub fn spawn_fs_watch(hwnd: HWND) {
    static STARTED: OnceLock<()> = OnceLock::new();

    if hwnd.is_null() || !fs_trace_enabled() || STARTED.set(()).is_err() {
        return;
    }
    let hwnd = hwnd as isize;
    let spawned = std::thread::Builder::new()
        .name("fs-watch".to_string())
        .spawn(move || fs_watch(hwnd as HWND));
    if spawned.is_err() {
        fs_trace("watch", || "sampler failed to start".to_string());
    }
}

/// Background colour (`COLORREF` 0x00BBGGRR) the window is erased/filled with before the app's
/// own frame arrives. Until the next frame is swapped, a just-gained area has nothing drawn in
/// it; this class has no background brush, so the compositor would show the desktop through
/// it. Answering the erase (and cover fills) with this colour keeps that gap the colour the
/// frame is about to paint.
static WINDOW_BACKGROUND: AtomicU32 = AtomicU32::new(0);

/// Sets the erase colour from `[r, g, b]`, stored as a `COLORREF` (`0x00BBGGRR`).
pub fn set_window_background(rgb: [u8; 3]) {
    WINDOW_BACKGROUND.store(
        u32::from(rgb[0]) | u32::from(rgb[1]) << 8 | u32::from(rgb[2]) << 16,
        Ordering::Relaxed,
    );
}

/// Fills the whole client area with the background colour (magenta under `RIV_FS_FILL_TEST`);
/// `false` when the DC/brush creation or `GetClientRect` fails.
fn erase_window_background(hwnd: HWND, hdc: winapi::shared::windef::HDC) -> bool {
    use winapi::um::wingdi::{CreateSolidBrush, DeleteObject};
    use winapi::um::winuser::{FillRect, GetClientRect};

    if hdc.is_null() {
        return false;
    }
    // SAFETY: `hdc` is a caller-supplied live DC (null-checked); `brush` is null-checked and
    // deleted on every path; `client` is a live local RECT written by `GetClientRect`; `FillRect`
    // and `GetPixel` only use the DC/brush for the duration of the call.
    unsafe {
        // `RIV_FS_FILL_TEST` paints the fill a colour nothing else uses, so a transition can be
        // watched to tell a filled moment from the desktop still showing through it.
        static FILL_TEST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let colour = if *FILL_TEST.get_or_init(|| std::env::var_os("RIV_FS_FILL_TEST").is_some()) {
            0x00FF_00FF
        } else {
            WINDOW_BACKGROUND.load(Ordering::Relaxed)
        };
        let brush = CreateSolidBrush(colour);
        if brush.is_null() {
            return false;
        }
        let mut client: RECT = std::mem::zeroed();
        let have_client = GetClientRect(hwnd, &mut client) != 0;
        if have_client {
            FillRect(hdc, &client, brush);
            // A drawing-context fill is only worth doing if it reaches the surface a GPU-backed
            // window is composited from: the pixel is read back to say that it did.
            let readback = if fs_trace_enabled() {
                use winapi::um::wingdi::GetPixel;
                let pixel = GetPixel(hdc, 4, 4);
                format!(" readback={pixel:#010x}")
            } else {
                String::new()
            };
            fs_trace("erase", || {
                format!(
                    "filled client {}x{}{readback}",
                    client.right - client.left,
                    client.bottom - client.top
                )
            });
        }
        DeleteObject(brush as *mut _);
        have_client
    }
}

/// Private message (`WM_APP + 0x4D52`) carrying a whole-rectangle placement to the window,
/// dispatched between frames. Payload lives in `POSTED_RECT` (wparam/lparam are 0).
///
/// A window resized from inside a frame shows the desktop while it grows: the frame being
/// painted still holds the old surface size, so only the old rectangle gets buffer content and
/// the compositor has nothing for the rest. Posted so it is dispatched after the current frame
/// is presented; the redraw that follows paints the whole new rectangle.
pub const WM_PLACE_RECT: UINT = 0x8000 + 0x4D52;

/// Posted by the safety timer (`spawn_ghost_down_safety_thread`), wparam = cover generation;
/// tears the cover down only if that generation is still current.
const WM_GHOST_DOWN: UINT = 0x8000 + 0x4D53;

/// Posts a covered native maximize/restore after the frame is presented (payload in
/// `POSTED_NATIVE_WINDOW_STATE`).
const WM_NATIVE_WINDOW_STATE: UINT = 0x8000 + 0x4D54;

/// Cover generation counter (>= 1): carried in `WM_GHOST_DOWN`'s wparam so a stale safety
/// timer cannot tear down a newer cover.
static GHOST_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Hard-cap safety delay: if the frame loop has not taken the ghost down within this (idle
/// viewer with no frames, stalled transition), the timer posts `WM_GHOST_DOWN` and the UI
/// thread tears down the still-current cover. Requires the UI thread to pump messages.
const GHOST_DOWN_SAFETY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// The rectangle a posted `WM_PLACE_RECT` carries, and whether it must be covered.
#[derive(Clone, Copy, Debug)]
struct PostedRect {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    cover_required: bool,
}

static POSTED_RECT: std::sync::Mutex<Option<PostedRect>> = std::sync::Mutex::new(None);

/// A native maximize/restore posted for the covered placement after the current frame.
#[derive(Clone, Copy, Debug)]
struct NativeWindowStateRequest {
    maximize: bool,
    target: crate::window_geometry::Rect,
    /// Position to settle the window at before maximizing so it picks the right display.
    park: Option<crate::window_geometry::Rect>,
}

static POSTED_NATIVE_WINDOW_STATE: std::sync::Mutex<Option<NativeWindowStateRequest>> =
    std::sync::Mutex::new(None);

/// True when the native window is currently visible (`WS_VISIBLE`).
pub fn is_window_visible(hwnd: HWND) -> bool {
    // SAFETY: `IsWindowVisible` is a handle-only query (no pointers); null is filtered first.
    !hwnd.is_null() && unsafe { winapi::um::winuser::IsWindowVisible(hwnd) != 0 }
}

/// Cloaks/uncloaks a window via DWM (`DWMWA_CLOAK = 13`): hides pixels even when `WS_VISIBLE` is true.
pub fn set_window_cloaked(hwnd: HWND, cloaked: bool) -> bool {
    use winapi::shared::minwindef::BOOL;
    use winapi::um::dwmapi::DwmSetWindowAttribute;

    if hwnd.is_null() {
        return false;
    }
    const DWMWA_CLOAK: u32 = 13;
    let value: BOOL = if cloaked { 1 } else { 0 };
    // SAFETY: `value` is a live stack `BOOL` and `cbAttribute` is its exact size; DWM copies
    // the value synchronously; `hwnd` is a handle (null-checked) and the HRESULT becomes the
    // result.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &value as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        ) >= 0
    }
}

/// Cloaks and hides a window for exit, then waits for DWM to commit the change.
///
/// `ShowWindow(SW_HIDE)` clears `WS_VISIBLE` synchronously and `DwmFlush` blocks at most
/// one vblank for the compositor to pick up hide + cloak, so no frame presented during
/// teardown reaches the screen.
#[allow(dead_code)]
pub fn hide_window_for_exit(hwnd: HWND) {
    use winapi::um::dwmapi::DwmFlush;
    use winapi::um::winuser::{ShowWindow, SW_HIDE};

    if hwnd.is_null() {
        return;
    }
    set_window_cloaked(hwnd, true);
    // SAFETY: handle-only calls (`ShowWindow`, `DwmFlush`); the HWND is null-checked above and
    // no pointers are passed.
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        DwmFlush();
    }
}

/// Cloaks and hides every open top-level window owned by this process's UI thread (the
/// viewer, Stash, Settings, dialogs, metadata viewer, resize ghost and zoom stage), then
/// flushes DWM once so none of them can present a teardown frame. `EnumThreadWindows` only
/// lists windows created by the calling thread; the process check keeps unrelated windows
/// out even in a shared-thread host.
#[cfg(target_os = "windows")]
pub fn hide_all_app_windows_for_exit() {
    use winapi::um::dwmapi::DwmFlush;
    use winapi::um::winuser::{EnumThreadWindows, GetWindowThreadProcessId, ShowWindow, SW_HIDE};

    struct HideList {
        process_id: u32,
        windows: Vec<HWND>,
    }

    // SAFETY: `EnumThreadWindows` calls this synchronously on this thread with the `&mut
    // HideList` we passed as lparam; the reference is unique for the duration of the call and
    // `hwnd` values are only stored, never dereferenced.
    unsafe extern "system" fn collect_thread_window(hwnd: HWND, lparam: LPARAM) -> i32 {
        let list = &mut *(lparam as *mut HideList);
        let mut process_id = 0u32;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id != 0 && process_id == list.process_id {
            list.windows.push(hwnd);
        }
        1
    }

    let mut list = HideList {
        process_id: std::process::id(),
        windows: Vec::new(),
    };
    // SAFETY: `list` is a live local passed by pointer as lparam to the callback above, which
    // runs synchronously within this call. Every collected HWND is used handle-only with
    // `set_window_cloaked`/`ShowWindow`; `DwmFlush` takes no arguments.
    unsafe {
        EnumThreadWindows(
            winapi::um::processthreadsapi::GetCurrentThreadId(),
            Some(collect_thread_window),
            &mut list as *mut HideList as LPARAM,
        );
        for hwnd in list.windows {
            set_window_cloaked(hwnd, true);
            ShowWindow(hwnd, SW_HIDE);
        }
        DwmFlush();
    }
}

/// `SetWindowTheme` ABI, resolved from `uxtheme.dll` via `GetProcAddress` (winapi's `uxtheme`
/// feature is not enabled).
// SAFETY: the resolved pointer is null-checked and transmuted to this exact
// `(HWND, PCWSTR, PCWSTR) -> i32` ABI; callers pass a live HWND and a NUL-terminated
// theme name or null.
type SetWindowThemeFn = unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32;

#[cfg(target_os = "windows")]
fn set_window_theme(hwnd: HWND, dark: bool) {
    use std::sync::OnceLock;
    use winapi::um::libloaderapi::{GetModuleHandleA, GetProcAddress};

    static SET_WINDOW_THEME: OnceLock<Option<SetWindowThemeFn>> = OnceLock::new();

    // SAFETY: `GetModuleHandleA`/`GetProcAddress` are argument-only and the address is
    // null-checked; the transmute matches the documented `SetWindowTheme(HWND, PCWSTR, PCWSTR)
    // -> HRESULT` signature of the uxtheme export.
    let set_window_theme = *SET_WINDOW_THEME.get_or_init(|| unsafe {
        let module = GetModuleHandleA(c"uxtheme.dll".as_ptr().cast());
        if module.is_null() {
            return None;
        }
        let address = GetProcAddress(module, c"SetWindowTheme".as_ptr().cast());
        if address.is_null() {
            None
        } else {
            Some(std::mem::transmute::<
                *mut winapi::shared::minwindef::__some_function,
                SetWindowThemeFn,
            >(address))
        }
    });

    let Some(set_window_theme) = set_window_theme else {
        return;
    };

    // Windows' own measure of "this window is dark". Passing `NULL` restores the class default;
    // passing `L""` instead *strips* visual styles (`SetWindowTheme` docs: an empty string
    // "does not match any section entries"), which leaves the caption buttons unthemed and is
    // not the same thing at all. `NULL` is what winit itself uses for the light theme.
    let dark_name: Vec<u16> = "DarkMode_Explorer\0".encode_utf16().collect();
    let name = if dark {
        dark_name.as_ptr()
    } else {
        std::ptr::null()
    };
    // SAFETY: `dark_name` is a NUL-terminated UTF-16 buffer that outlives the call; the light
    // branch passes a null theme name, documented to restore the class default. The resolved
    // pointer was null-checked and matches the function pointer type above.
    unsafe {
        set_window_theme(hwnd, name, std::ptr::null());
    }
}

/// Whether this build accepts the Windows 11 caption-colour attributes (build 22000+). The
/// first write decides and is cached process-wide for the first HWND passed in; probing with
/// `DWMWA_COLOR_DEFAULT` leaves that window unchanged.
#[cfg(target_os = "windows")]
fn supports_caption_colors(hwnd: HWND) -> bool {
    use std::sync::OnceLock;
    use winapi::um::dwmapi::DwmSetWindowAttribute;

    static SUPPORTED: OnceLock<bool> = OnceLock::new();

    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
    // SAFETY: `DWMWA_COLOR_DEFAULT` is a live `u32` of exactly the `size_of::<u32>()` passed;
    // DWM copies it synchronously; `hwnd` is a plain handle.
    *SUPPORTED.get_or_init(|| unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &DWMWA_COLOR_DEFAULT as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        ) >= 0
    })
}

#[cfg(not(target_os = "windows"))]
fn set_window_theme(_hwnd: HWND, _dark: bool) {}

/// Whether Windows draws a frame for this window (`WS_CAPTION`), i.e. whether there is a
/// non-client area whose colours a theme change could affect.
fn has_non_client_area(hwnd: HWND) -> bool {
    use winapi::um::winuser::{GetWindowLongW, GWL_STYLE, WS_CAPTION};

    // SAFETY: `GetWindowLongW` is a handle-only query (returns 0 on a stale HWND); no pointers.
    unsafe { 0 != (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION) }
}

/// `SetWindowCompositionAttribute(hwnd, WCA_USEDARKMODECOLORS)` — the undocumented switch
/// winit's own dark-mode support flips; it is what actually recolours the caption bar fill and
/// its buttons.
///
/// NOT the same as `DWMWA_USE_IMMERSIVE_DARK_MODE`: `DwmGetWindowAttribute` reports that DWM
/// attribute even when this switch has set the window's dark-mode colours the other way —
/// writing only the DWM half is why the bar could stay light on a dark theme.
#[cfg(target_os = "windows")]
fn set_composition_dark_mode(hwnd: HWND, dark: bool) {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use winapi::shared::minwindef::BOOL;
    use winapi::um::libloaderapi::{GetModuleHandleA, GetProcAddress};

    // SAFETY: the resolved pointer is null-checked and transmuted to this exact
    // `(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> BOOL` ABI; the call site passes a
    // live HWND and a live `WINDOWCOMPOSITIONATTRIBDATA` read synchronously.
    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> BOOL;

    // Layout is the same `WINDOWCOMPOSITIONATTRIBDATA` winit declares for this call.
    #[repr(C)]
    #[allow(non_snake_case, clippy::upper_case_acronyms)]
    struct WINDOWCOMPOSITIONATTRIBDATA {
        Attrib: u32,
        pvData: *mut c_void,
        cbData: usize,
    }

    const WCA_USEDARKMODECOLORS: u32 = 26;

    static SET_WINDOW_COMPOSITION_ATTRIBUTE: OnceLock<Option<SetWindowCompositionAttributeFn>> =
        OnceLock::new();

    // SAFETY: argument-only loader calls; the export address is null-checked then transmuted to
    // user32's `(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> BOOL` signature.
    let function = *SET_WINDOW_COMPOSITION_ATTRIBUTE.get_or_init(|| unsafe {
        let module = GetModuleHandleA(c"user32.dll".as_ptr().cast());
        if module.is_null() {
            return None;
        }
        let address = GetProcAddress(module, c"SetWindowCompositionAttribute".as_ptr().cast());
        if address.is_null() {
            None
        } else {
            Some(std::mem::transmute::<
                *mut winapi::shared::minwindef::__some_function,
                SetWindowCompositionAttributeFn,
            >(address))
        }
    });

    let Some(function) = function else {
        return;
    };

    // SAFETY: `value` and `data` are live stack locals; `pvData` points at `value` and `cbData`
    // is its exact 4-byte size. user32 reads them synchronously; `function` was null-checked.
    unsafe {
        // A `BOOL` (i32), not a Rust `bool`: the API reads four bytes.
        let mut value: BOOL = if dark { 1 } else { 0 };
        let mut data = WINDOWCOMPOSITIONATTRIBDATA {
            Attrib: WCA_USEDARKMODECOLORS,
            pvData: &mut value as *mut BOOL as *mut c_void,
            cbData: std::mem::size_of::<BOOL>(),
        };
        function(hwnd, &mut data);
    }
}

#[cfg(not(target_os = "windows"))]
fn set_composition_dark_mode(_hwnd: HWND, _dark: bool) {}

/// Gives the caption bar explicit caption, caption-text and border colours (Windows 11 build
/// 22000+). Unlike the theme hints these are not re-derived from the system setting, so the
/// native bar keeps matching the app's theme even while Windows is in the other mode; the tones
/// are the app palettes' chrome/text/border.
#[cfg(target_os = "windows")]
fn set_caption_colors(hwnd: HWND, dark: bool) {
    use winapi::um::dwmapi::DwmSetWindowAttribute;

    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;

    // Same chrome/text/border tones the app's dialog palettes use, as COLORREF (0x00BBGGRR).
    let (caption, text, border) = if dark {
        (rgb(29, 30, 34), rgb(233, 234, 237), rgb(54, 55, 61))
    } else {
        (rgb(249, 250, 251), rgb(20, 22, 26), rgb(196, 201, 210))
    };

    let size = std::mem::size_of::<u32>() as u32;
    // SAFETY: each `color` is a live `u32` matching `size == size_of::<u32>()`; DWM copies it
    // synchronously; failure HRESULTs (pre-22000 builds) are ignored.
    unsafe {
        for (attribute, color) in [
            (DWMWA_CAPTION_COLOR, caption),
            (DWMWA_TEXT_COLOR, text),
            (DWMWA_BORDER_COLOR, border),
        ] {
            let _ = DwmSetWindowAttribute(hwnd, attribute, &color as *const u32 as *const _, size);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn set_caption_colors(_hwnd: HWND, _dark: bool) {}

/// Windows `COLORREF` (0x00BBGGRR) from separate channels.
#[cfg(target_os = "windows")]
fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

/// Forces the non-client area of a window to repaint in its current (in)active state.
///
/// `DwmSetWindowAttribute` on the immersive dark-mode attribute recolours the caption bar but
/// leaves it reading the state it was painted with: the bar keeps the previous colours until
/// the activation state actually changes, which is why a themed window could show a light
/// caption bar in dark mode. This is the same pair of `WM_NCACTIVATE` messages egui-winit sends
/// after `ViewportCommand::SetTheme`.
fn refresh_non_client_activation(hwnd: HWND) {
    use winapi::um::winuser::{
        GetActiveWindow, GetWindowLongW, IsWindow, SendMessageW, GWL_EXSTYLE, WM_NCACTIVATE,
        WS_EX_NOACTIVATE,
    };

    // SAFETY: handle-only queries and synchronous `SendMessageW` to this thread's window
    // (`WM_NCACTIVATE` with 0/1; no pointers cross the call). `IsWindow` is checked first.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return;
        }
        // Tool windows and `WS_EX_NOACTIVATE` windows never become active, so they are kept in
        // their inactive look instead of being activated to force the repaint.
        let no_activate = 0 != (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE);
        if !no_activate && GetActiveWindow() == hwnd {
            // Active already: inactive -> active makes Windows recompute the caption bar.
            SendMessageW(hwnd, WM_NCACTIVATE, 0, 0);
            SendMessageW(hwnd, WM_NCACTIVATE, 1, 0);
        } else {
            // Keep the inactive look: do not activate a window that does not have the focus.
            SendMessageW(hwnd, WM_NCACTIVATE, 0, 0);
        }
    }
}

/// Set when the wndproc sees `WM_SETTINGCHANGE` (broadcast to every top-level window): the OS
/// may have re-themed our windows behind the app's back. This is why the frame-theme repair is
/// event-driven instead of polled — the app loop takes this flag once per frame and drops the
/// frame-theme record.
static FRAME_THEME_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Takes the "the OS may have re-themed our windows" flag, clearing it.
pub fn take_frame_theme_dirty() -> bool {
    FRAME_THEME_DIRTY.swap(false, std::sync::atomic::Ordering::SeqCst)
}

fn note_frame_theme_may_have_changed() {
    FRAME_THEME_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Per-window record of the last frame theme written: `(hwnd, dark)`, one entry per hwnd.
/// Only skips redundant writes: `WM_NCACTIVATE` is a message, so re-sending it every frame for
/// every detached window would be wasted UI-thread work. Invalidated by
/// [`forget_window_frame_theme`] / [`forget_all_window_frame_themes`] when the OS or the app
/// changes something behind it.
#[cfg(target_os = "windows")]
static SYNCED_FRAME_THEME: std::sync::Mutex<Vec<(isize, bool)>> = std::sync::Mutex::new(Vec::new());

/// Records `(hwnd, dark)`; returns `true` when it was already the recorded state, meaning the
/// caller has nothing to write.
#[cfg(target_os = "windows")]
fn frame_theme_already_written(hwnd: HWND, dark: bool) -> bool {
    let mut synced = SYNCED_FRAME_THEME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let key = (hwnd as isize, dark);
    if synced.contains(&key) {
        return true;
    }
    synced.retain(|(synced_hwnd, _)| *synced_hwnd != key.0);
    synced.push(key);
    false
}

#[cfg(target_os = "windows")]
fn forget_synced_frame_theme(hwnd: HWND) {
    let mut synced = SYNCED_FRAME_THEME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    synced.retain(|(synced_hwnd, _)| *synced_hwnd != hwnd as isize);
}

/// Drops a closed window's frame-theme record, so its handle cannot answer for the next window
/// the OS creates on a recycled handle.
pub fn forget_window_frame_theme(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    forget_synced_frame_theme(hwnd);
}

/// Drops every window's record, so the next sync writes all three switches.
///
/// Used when the OS re-themes the windows behind the app: winit answers a system app-theme
/// change (`WM_SETTINGCHANGE`) by re-theming every window in the system theme, which leaves the
/// record claiming a state the window is no longer in.
pub fn forget_all_window_frame_themes() {
    #[cfg(target_os = "windows")]
    {
        let mut synced = SYNCED_FRAME_THEME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        synced.clear();
    }
}

/// Syncs a native window's non-client frame (caption bar, window menu, scrollbars) to `dark`.
///
/// Three switches decide the frame look; they are not interchangeable, and Windows honours
/// whichever ran last:
/// * `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)` — window dark-mode colours; what
///   actually recolours the caption bar fill and its buttons (winit flips it too).
/// * `SetWindowTheme(hwnd, "DarkMode_Explorer" | NULL)` — controls the window draws itself:
///   caption glyphs, window menu, scrollbars. `NULL` restores the class default; `L""` would
///   *strip* visual styles, so light mode passes `NULL`.
/// * `DWMWA_USE_IMMERSIVE_DARK_MODE` (20; 19 before 20H1) — the compositor's own copy.
/// Written in winit's order (theme, composition, then DWM). On Win11 `set_caption_colors` then
/// pins explicit caption/text/border colours so the OS cannot re-derive them.
///
/// Callers used to write only the DWM attribute, leaving the other two at the system theme
/// winit picked at creation — the black-caption-in-light-mode bug. All switches are written on
/// every state change now.
///
/// Cheap to call every frame by design: `frame_theme_already_written` comes first (one mutex +
/// small vec scan, no syscalls) and returns early on a recorded `(hwnd, dark)`; only a missing
/// or changed pair reaches the native calls, `WM_NCACTIVATE` and the diag trace. Returns `false`
/// when `hwnd` is null or `IsWindow` fails (a recorded pair returns `true` without rechecking
/// liveness).
pub fn set_window_dark_titlebar(hwnd: HWND, dark: bool) -> bool {
    use winapi::shared::minwindef::BOOL;
    use winapi::um::dwmapi::{DwmGetWindowAttribute, DwmSetWindowAttribute};
    use winapi::um::winuser::IsWindow;

    if hwnd.is_null() {
        return false;
    }
    // Record check first: the fast path once the window is themed.
    if frame_theme_already_written(hwnd, dark) {
        return true;
    }
    // SAFETY: handle-only DWM/user32 calls with live stack buffers of the exact sizes passed:
    // `value` (BOOL), and `&mut 0` is a temporary BOOL alive to the end of its statement for the
    // capability probe. All pointers are read synchronously; HRESULTs are checked or ignored.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
        let value: BOOL = if dark { 1 } else { 0 };

        // Which attribute this build understands. Windows 10 before 20H1 only has 19.
        let attribute_20_works = DwmGetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &mut 0 as *mut BOOL as *mut _,
            std::mem::size_of::<BOOL>() as u32,
        ) >= 0;
        let attribute = if attribute_20_works {
            DWMWA_USE_IMMERSIVE_DARK_MODE
        } else {
            DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1
        };

        // Winit's order: theme name, then composition colours, then the DWM hint. All three are
        // required — each drives a different layer (controls, caption fill, compositor) and
        // whichever ran last wins.
        set_window_theme(hwnd, dark);
        set_composition_dark_mode(hwnd, dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            attribute,
            &value as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );

        // Win11 explicit caption colours take the OS mode out of the picture: the three switches
        // above are only *hints* Windows may re-derive from the system theme, whereas an
        // explicit colour is not. Same tones as the app's own chrome, so the bar matches.
        if supports_caption_colors(hwnd) {
            set_caption_colors(hwnd, dark);
        }
        // One line per real theme change (not per frame): evidence for a caption/app mismatch,
        // recording whether caption colours are supported and whether the window is decorated.
        crate::diag::trace(
            "frame-theme",
            &format!(
                "hwnd={hwnd:p} dark={dark} caption_colors={} decorated={}",
                supports_caption_colors(hwnd),
                has_non_client_area(hwnd),
            ),
        );

        // The non-client area only *redraws* when told to repaint its activation state;
        // otherwise the new colours wait for the next activation change (minutes away). Skipped
        // for undecorated windows (the main viewer has no non-client area) as pure overhead.
        if has_non_client_area(hwnd) {
            refresh_non_client_activation(hwnd);
        }
        true
    }
}

/// True when DWM reports the window as cloaked (`DWMWA_CLOAKED = 14`).
pub fn is_window_cloaked(hwnd: HWND) -> bool {
    use winapi::um::dwmapi::DwmGetWindowAttribute;

    if hwnd.is_null() {
        return false;
    }
    const DWMWA_CLOAKED: u32 = 14;
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` is a live `u32` of exactly the `size_of::<u32>()` passed; DWM writes
    // into it synchronously and the HRESULT is checked before reading.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr >= 0 && cloaked != 0
}

/// Drops any queued `WM_PLACE_RECT` rectangle so an in-flight post becomes a no-op.
pub fn clear_posted_window_rect() {
    *POSTED_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Stores a rectangle for the in-flight `WM_PLACE_RECT` post and rolls the record back when the
/// post itself fails, so one transient `PostMessageW` failure cannot make an identical retry look
/// like an already-queued no-op. Returns `true` when the same request is already queued.
fn post_window_rect_into(
    slot: &std::sync::Mutex<Option<PostedRect>>,
    rect: crate::window_geometry::Rect,
    cover_required: bool,
    post: impl FnOnce() -> bool,
) -> bool {
    {
        let mut posted = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if posted.as_ref().is_some_and(|existing| {
            existing.left == rect.left
                && existing.top == rect.top
                && existing.width == rect.width()
                && existing.height == rect.height()
                && existing.cover_required == cover_required
        }) {
            return true;
        }
        *posted = Some(PostedRect {
            left: rect.left,
            top: rect.top,
            width: rect.width(),
            height: rect.height(),
            cover_required,
        });
    }
    let posted = post();
    if !posted {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
    posted
}

/// Hands a window its new rectangle for after the frame being drawn.
///
/// `cover_required` marks a placement that belongs to a transition: an opaque cover (the
/// prepared screenshot, or the solid background fallback) must stand over the new rectangle
/// before the window changes shape, and the main window is cloaked only behind that cover.
pub fn post_window_rect(
    hwnd: HWND,
    rect: crate::window_geometry::Rect,
    cover_required: bool,
) -> bool {
    use winapi::um::winuser::PostMessageW;

    if hwnd.is_null() {
        return false;
    }
    post_window_rect_into(&POSTED_RECT, rect, cover_required, || {
        arm_fs_watch(1500);
        fs_trace("place", || {
            format!(
                "posted ({},{}) {}x{} current={:?}",
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
                window_rect(hwnd).map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)),
            )
        });
        // SAFETY: `PostMessageW` only queues the message — wparam/lparam are 0 and the rect
        // travels in `POSTED_RECT`, so no pointer outlives this call. `hwnd` was null-checked.
        unsafe { PostMessageW(hwnd, WM_PLACE_RECT, 0, 0) != 0 }
    })
}

/// Applies the rectangle a `WM_PLACE_RECT` carries.
fn place_posted_rect(hwnd: HWND) {
    let posted = POSTED_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let Some(PostedRect {
        left,
        top,
        width,
        height,
        cover_required,
    }) = posted
    else {
        return;
    };
    if width <= 0 || height <= 0 {
        return;
    }
    crate::diag::trace(
        "rect",
        &format!("placing the posted rect ({left},{top}) {width}x{height}"),
    );
    fs_trace("place", || {
        format!("applying ({left},{top}) {width}x{height}")
    });

    let target = crate::window_geometry::Rect::new(left, top, left + width, top + height);
    let covers = covers_display(left, top, width, height);
    let zoom_active = crate::windows_zoom_stage::is_zoom_session_active();
    let (our_transition_active, our_cloak) = {
        let state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.active, state.active && state.owns_cloak)
    };
    let already_cloaked = is_window_cloaked(hwnd);
    let window_visible = is_window_visible(hwnd);
    // Our own transition's cloak must not hide the fact that this window is ours to cover:
    // only an external owner (startup, exit, zoom stage) makes it off-limits.
    let can_cover = window_visible && (!already_cloaked || our_cloak) && !zoom_active;
    let cover_required_now = cover_required || our_transition_active;
    // The opaque cover has to be on screen before anything about the window changes. The hole is
    // the composition the resize lands in, so a picture queued alongside the resize is not there
    // yet: it is presented first, and the rectangle follows it. When the screenshot frame never
    // arrived, the solid background fallback stands in its place.
    let covered = if can_cover && cover_required_now {
        let shown = show_cover_for_placement(left, top, width, height, true);
        if shown {
            // SAFETY: `DwmFlush` takes no arguments and just blocks for the compositor.
            unsafe { winapi::um::dwmapi::DwmFlush() };
            fs_trace("ghost", || "synced".to_string());
        }
        shown
    } else {
        discard_prepared_cover();
        false
    };
    // Never cloak bare: only behind the opaque cover that is already on screen, and never a
    // cloak another owner holds (startup preroll, exit, or the floating zoom stage).
    let mut owns_cloak = false;
    if covered {
        if already_cloaked {
            owns_cloak = our_cloak && !zoom_active;
        } else if may_cloak_behind_cover(covered, window_visible, already_cloaked, zoom_active) {
            if set_window_cloaked(hwnd, true) {
                // SAFETY: `DwmFlush` takes no arguments and just blocks for the compositor.
                unsafe { winapi::um::dwmapi::DwmFlush() };
                owns_cloak = true;
            }
        }
    }

    RESTORE_WRITE.store(true, Ordering::SeqCst);
    // The frame recalculation rides with the placement, now behind the opaque cover: on its own
    // it discards composited content, and done before the cover showed it emptied the window
    // where the desktop was visible.
    strip_thick_frame(hwnd);
    set_window_rect(hwnd, left, top, width, height);
    fs_trace("place", || "applied".to_string());
    RESTORE_WRITE.store(false, Ordering::SeqCst);
    if covered {
        let _ = arm_covered_state(hwnd, target, true, owns_cloak, true);
        wake_for_covered_transition(hwnd);
    }
    if window_visible && !already_cloaked && covers {
        paint_window_background_now(hwnd);
    }
}

/// Last accepted `(width, height)` of the window rect, updated by
/// `size_change_crosses_a_display` on every non-minimized report.
static LAST_SIZE: std::sync::Mutex<Option<(i32, i32)>> = std::sync::Mutex::new(None);

/// Did this resize take the window to a whole display, or off one?
///
/// Both directions are the fullscreen transition. Growing leaves an area with nothing drawn in
/// it, and shrinking hands back the area the display had: the window is filled either way.
fn size_change_crosses_a_display(hwnd: HWND, reported_width: i32, reported_height: i32) -> bool {
    // A minimize (`SIZE_MINIMIZED`, 0x0) must not overwrite the last real size with zeroes.
    if reported_width <= 0 || reported_height <= 0 {
        return false;
    }
    let Some(rect) = window_rect(hwnd) else {
        return false;
    };
    let size = (rect.right - rect.left, rect.bottom - rect.top);
    let previous = LAST_SIZE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .replace(size);
    let covers = |(width, height): (i32, i32)| {
        covers_display(rect.left, rect.top, width, height)
            || covers_display(
                rect.left + (rect.right - rect.left - width) / 2,
                rect.top + (rect.bottom - rect.top - height) / 2,
                width,
                height,
            )
    };
    covers(size) || previous.map(covers).unwrap_or(false)
}

/// Whether `(left, top, width, height)` matches within 2 px the monitor or work area of the
/// display under its centre point.
fn covers_display(left: i32, top: i32, width: i32, height: i32) -> bool {
    let Some(display) = monitor_info_at(left + width / 2, top + height / 2) else {
        return false;
    };
    let fits = |rect: RECT| {
        (rect.left - left).abs() <= 2
            && (rect.top - top).abs() <= 2
            && (rect.right - rect.left - width).abs() <= 2
            && (rect.bottom - rect.top - height).abs() <= 2
    };
    fits(display.monitor) || fits(display.work)
}

/// Fills the window now, rather than when the erase message arrives.
fn paint_window_background_now(hwnd: HWND) {
    use winapi::um::winuser::{GetDC, ReleaseDC};

    // SAFETY: `GetDC` returns an owned DC or null (checked); it is used only for synchronous
    // GDI calls and released with `ReleaseDC` on the same hwnd.
    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.is_null() {
            return;
        }
        erase_window_background(hwnd, hdc);
        ReleaseDC(hwnd, hdc);
    }
}

// ── The picture a resize happens behind ───────────────────────────────────────────────

/// Cached handle (0 until created) of the layered ghost window that covers a resize.
static GHOST_WINDOW: AtomicIsize = AtomicIsize::new(0);

fn ghost_class() -> Vec<u16> {
    wide(OsStr::new("RustImageViewerResizeGhost"))
}

/// The singleton ghost window, created (and its class registered) on first use; `None` if
/// creation fails. Never destroyed.
fn ghost_window() -> Option<HWND> {
    use winapi::um::winuser::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    let existing = GHOST_WINDOW.load(Ordering::SeqCst);
    if existing != 0 {
        return Some(existing as HWND);
    }

    // SAFETY: `class` is NUL-terminated UTF-16 and alive for the whole block; `window_class` is
    // zeroed then filled with DefWindowProcW, the module instance and the class name.
    // CreateWindowExW only reads its pointer args during the call (menu/parent/param null) and
    // the extents are 1x1. A failed re-registration of the same class name is expected and
    // ignored.
    unsafe {
        use winapi::um::libloaderapi::GetModuleHandleW;

        let instance = GetModuleHandleW(std::ptr::null());
        let class = ghost_class();
        let mut window_class: WNDCLASSW = std::mem::zeroed();
        window_class.lpfnWndProc = Some(DefWindowProcW);
        window_class.hInstance = instance;
        window_class.lpszClassName = class.as_ptr();
        // A second registration of the same class fails, and the class is already there.
        RegisterClassW(&window_class);

        let hwnd = CreateWindowExW(
            // Click-through: a stray press while it stands belongs to the viewer underneath.
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return None;
        }
        // The cover only ever stands still over the placement: no snap transition, no rounded
        // corners or border for the DWM frame to compose around it.
        remove_dwm_window_frame(hwnd);
        disable_window_transitions(hwnd);
        GHOST_WINDOW.store(hwnd as isize, Ordering::SeqCst);
        Some(hwnd)
    }
}

/// A top-down 32-bit BI_RGB DIB: `(memory DC, bitmap, bits)`. Caller owns the DC and bitmap;
/// when the bitmap was selected into the DC, restore the previously selected object
/// (`SelectObject`) before deleting the bitmap, and delete the DC last. `bits` is the
/// bitmap's pixel memory, valid until the bitmap is deleted. `None` on DC/DIB creation failure
/// (DC cleaned up).
fn create_dib(
    screen: winapi::shared::windef::HDC,
    width: i32,
    height: i32,
) -> Option<(
    winapi::shared::windef::HDC,
    winapi::shared::windef::HBITMAP,
    *mut u32,
)> {
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };

    // SAFETY: `memory` is null-checked; `header` is a zeroed BITMAPINFO with `biSize` set and
    // top-down 32-bit BI_RGB fields filled; `bits` is a live out-pointer written once by
    // CreateDIBSection. On bitmap failure the DC is deleted before returning `None`.
    unsafe {
        let memory = CreateCompatibleDC(screen);
        if memory.is_null() {
            return None;
        }
        let mut header: BITMAPINFO = std::mem::zeroed();
        header.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        header.bmiHeader.biWidth = width;
        header.bmiHeader.biHeight = -height;
        header.bmiHeader.biPlanes = 1;
        header.bmiHeader.biBitCount = 32;
        header.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut winapi::ctypes::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            memory,
            &header,
            DIB_RGB_COLORS,
            &mut bits as *mut *mut winapi::ctypes::c_void,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() {
            DeleteDC(memory);
            return None;
        }
        Some((memory, bitmap, bits as *mut u32))
    }
}

/// Does the window, as it stands, cover a whole display?
pub fn window_covers_display(hwnd: HWND) -> bool {
    let Some(rect) = window_rect(hwnd) else {
        return false;
    };
    covers_display(
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    )
}

/// Destination rectangle `(left, top, width, height)` for a uniform aspect-preserving fit of a
/// `source_w` x `source_h` frame inside a `target_w` x `target_h` surface, centred and filling
/// the target up to its edges. `None` for any zero or degenerate dimension.
fn aspect_fit_destination(
    source_w: usize,
    source_h: usize,
    target_w: usize,
    target_h: usize,
) -> Option<(i32, i32, i32, i32)> {
    if source_w == 0 || source_h == 0 || target_w == 0 || target_h == 0 {
        return None;
    }
    let scale = (target_w as f64 / source_w as f64).min(target_h as f64 / source_h as f64);
    let width = ((source_w as f64 * scale).round() as i64).clamp(1, target_w as i64) as i32;
    let height = ((source_h as f64 * scale).round() as i64).clamp(1, target_h as i64) as i32;
    let left = ((target_w as i64 - width as i64) / 2) as i32;
    let top = ((target_h as i64 - height as i64) / 2) as i32;
    Some((left, top, width, height))
}

/// Clamps a `source_crop` `(x, y, width, height)` to the `source_w` x `source_h` frame.
/// `None` when the crop is degenerate or its intersection with the frame is empty.
fn clamp_cover_source_crop(
    crop: (i32, i32, i32, i32),
    source_w: usize,
    source_h: usize,
) -> Option<(i32, i32, i32, i32)> {
    let (x, y, width, height) = crop;
    if width <= 0 || height <= 0 || source_w == 0 || source_h == 0 {
        return None;
    }
    let left = i64::from(x).max(0);
    let top = i64::from(y).max(0);
    let right = (i64::from(x) + i64::from(width)).min(source_w as i64);
    let bottom = (i64::from(y) + i64::from(height)).min(source_h as i64);
    let clamped_w = right - left;
    let clamped_h = bottom - top;
    if clamped_w <= 0 || clamped_h <= 0 {
        return None;
    }
    Some((left as i32, top as i32, clamped_w as i32, clamped_h as i32))
}

/// Source rectangle `(x, y, width, height)` of a centre-crop of `crop` that matches the target
/// aspect ratio as closely as whole source pixels allow, filling the target along both axes.
///
/// The crop is kept whole on the axis where its aspect is tighter than the target and centred on
/// the axis where it is wider, so the result never leaves the supplied crop.
fn aspect_fill_source_crop(
    crop: (i32, i32, i32, i32),
    target_w: usize,
    target_h: usize,
) -> Option<(i32, i32, i32, i32)> {
    let (crop_x, crop_y, crop_w, crop_h) = crop;
    let crop_w = i64::from(crop_w);
    let crop_h = i64::from(crop_h);
    if crop_w <= 0 || crop_h <= 0 || target_w == 0 || target_h == 0 {
        return None;
    }
    let target_w = target_w as i64;
    let target_h = target_h as i64;
    // Compare `crop_w / crop_h` against `target_w / target_h` without rounding.
    let (src_w, src_h) = if crop_w * target_h > target_w * crop_h {
        // Wider than the target: keep the full height and centre-crop the width.
        let width = (2 * crop_h * target_w + target_h) / (2 * target_h);
        (width.clamp(1, crop_w), crop_h)
    } else {
        // Taller than the target (or the same aspect): keep the full width and centre-crop the
        // height.
        let height = (2 * crop_w * target_h + target_w) / (2 * target_w);
        (crop_w, height.clamp(1, crop_h))
    };
    let src_x = i64::from(crop_x) + (crop_w - src_w) / 2;
    let src_y = i64::from(crop_y) + (crop_h - src_h) / 2;
    Some((src_x as i32, src_y as i32, src_w as i32, src_h as i32))
}

/// Source and destination rects `(x, y, w, h)` for the cover blit. With `source_crop` (the
/// Fullscreen → Floating case) the solo media quad alone is aspect-filled and centre-cropped
/// into the target so no fullscreen background bars reach the cover; without it all other
/// placements aspect-fit the whole frame into the target.
fn cover_blit_geometry(
    source_w: usize,
    source_h: usize,
    target_w: usize,
    target_h: usize,
    source_crop: Option<(i32, i32, i32, i32)>,
) -> Option<((i32, i32, i32, i32), (i32, i32, i32, i32))> {
    match source_crop {
        Some(crop) => {
            let crop = clamp_cover_source_crop(crop, source_w, source_h)?;
            let source = aspect_fill_source_crop(crop, target_w, target_h)?;
            Some((source, (0, 0, target_w as i32, target_h as i32)))
        }
        None => {
            let destination = aspect_fit_destination(source_w, source_h, target_w, target_h)?;
            Some(((0, 0, source_w as i32, source_h as i32), destination))
        }
    }
}

/// Renders the frame the viewer has just painted (`words`, one 0xAARRGGBB word per pixel) over
/// `rect` into a prepared cover for the coming placement.
///
/// A resize takes the window's composited surface with it: until the new-size frame is painted
/// the covered area is empty and the desktop shows through. That hole is one refresh wide
/// (7 ms at 144 Hz), too short to repaint, so the already-rendered frame is stretched over the
/// rectangle the window is about to take. `words` must hold at least `source_w * source_h`
/// pixels; nothing is prepared without it — a ghost over the wrong picture would be worse
/// than the hole.
fn prepare_cover(
    rect: crate::window_geometry::Rect,
    source_w: usize,
    source_h: usize,
    source_crop: Option<(i32, i32, i32, i32)>,
    words: &[u32],
) -> bool {
    use winapi::um::wingdi::{
        CreateSolidBrush, DeleteDC, DeleteObject, SelectObject, SetBrushOrgEx, SetStretchBltMode,
        StretchBlt, HALFTONE, SRCCOPY,
    };
    use winapi::um::winuser::{FillRect, GetDC, ReleaseDC};

    let (width, height) = (rect.width(), rect.height());
    if width <= 0 || height <= 0 || source_w == 0 || source_h == 0 {
        return false;
    }
    if words.len() < source_w * source_h {
        return false;
    }
    let Some(((src_x, src_y, src_w, src_h), (dst_left, dst_top, dst_w, dst_h))) =
        cover_blit_geometry(
            source_w,
            source_h,
            width as usize,
            height as usize,
            source_crop,
        )
    else {
        return false;
    };
    if ghost_window().is_none() {
        return false;
    }

    // SAFETY: `screen` is null-checked; both DIBs come from `create_dib` and are freed on every
    // exit path (source always; cover on the fail path, else owned by `PREPARED_COVER`); the
    // `words.len() >= source_w * source_h` check above makes the copy and sample in bounds
    // (`cover_blit_geometry` clamps the source rect to the frame); both bitmaps are selected
    // before drawing. On the fail path both old objects are restored before deletion; on success
    // the source's is restored and the cover DC/bitmap are handed off with `previous_cover`,
    // which `drop_prepared_cover` restores before deleting the bitmap. The `cover_bits.add`
    // indices are strictly below `width * height` (both dimensions >= 1 checked).
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return false;
        }

        let Some((source_dc, source_bitmap, source_bits)) =
            create_dib(screen, source_w as i32, source_h as i32)
        else {
            ReleaseDC(std::ptr::null_mut(), screen);
            return false;
        };
        let Some((cover_dc, cover_bitmap, cover_bits)) = create_dib(screen, width, height) else {
            DeleteObject(source_bitmap as *mut _);
            DeleteDC(source_dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            return false;
        };

        // The frame is in compositor layout: one 32-bit word per pixel, BGRA bytes (blue low).
        std::slice::from_raw_parts_mut(source_bits, source_w * source_h)
            .copy_from_slice(&words[..source_w * source_h]);

        // Both surfaces have to be selected into their contexts: a device context created for a
        // bitmap does not draw with it until it is, and one that is not holds a blank surface.
        let previous_source = SelectObject(source_dc, source_bitmap as *mut _);
        let previous_cover = SelectObject(cover_dc, cover_bitmap as *mut _);
        // The background stands where the picture does not reach: the cover is never a hole.
        let cover = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let brush = CreateSolidBrush(WINDOW_BACKGROUND.load(Ordering::Relaxed));
        if !brush.is_null() {
            FillRect(cover_dc, &cover, brush);
            DeleteObject(brush as *mut _);
        }
        // Both DIBs are top-down (`biHeight = -height`), so StretchBlt maps top to top and the
        // picture stays upright. `cover_blit_geometry` decides src/dst: the crop case fills the
        // target edge to edge with the media crop, the plain case aspect-fits the whole frame
        // (never a 1:1 crop or a postage stamp). Bars left over from differing aspects keep the
        // background fill.
        SetStretchBltMode(cover_dc, HALFTONE);
        SetBrushOrgEx(cover_dc, 0, 0, std::ptr::null_mut());
        let stretched = StretchBlt(
            cover_dc, dst_left, dst_top, dst_w, dst_h, source_dc, src_x, src_y, src_w, src_h,
            SRCCOPY,
        );
        if stretched == 0 {
            // Never stand a blank background cover over the resize: without the picture the hole
            // it stands in for is the lesser evil.
            if !previous_source.is_null() {
                SelectObject(source_dc, previous_source);
            }
            if !previous_cover.is_null() {
                SelectObject(cover_dc, previous_cover);
            }
            DeleteObject(source_bitmap as *mut _);
            DeleteDC(source_dc);
            DeleteObject(cover_bitmap as *mut _);
            DeleteDC(cover_dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            return false;
        }

        let sample =
            words[((src_y + src_h / 2) as usize) * source_w + (src_x + src_w / 2) as usize];
        let middle = (height / 2) as usize * width as usize + (width / 2) as usize;
        let drawn_pixel = *cover_bits.add(middle);
        let corner = *cover_bits.add((height / 8) as usize * width as usize + (width / 8) as usize);
        fs_trace("ghost", || {
            format!(
                "prepared ({},{}) {width}x{height} from {source_w}x{source_h} crop={source_crop:?} \
                 dst=({dst_left},{dst_top}) {dst_w}x{dst_h} sample={:06x} drawn={:06x},{:06x}",
                rect.left, rect.top, sample, drawn_pixel, corner
            )
        });

        let mut prepared = PREPARED_COVER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drop_prepared_cover(prepared.take());
        *prepared = Some(PreparedCover {
            dc: cover_dc as isize,
            bitmap: cover_bitmap as isize,
            previous_bitmap: previous_cover as isize,
            left: rect.left,
            top: rect.top,
            width,
            height,
        });

        if !previous_source.is_null() {
            SelectObject(source_dc, previous_source);
        }
        DeleteObject(source_bitmap as *mut _);
        DeleteDC(source_dc);
        ReleaseDC(std::ptr::null_mut(), screen);

        true
    }
}

/// The cover built for a placement, standing ready until the placement arrives.
///
/// GDI handles are stored as integers and used/deleted only on the UI thread that created them.
/// `bitmap` is selected into `dc`; `previous_bitmap` is the object `SelectObject` returned when
/// it was selected in (0 for null or -1 for `HGDI_ERROR` when the selection failed).
/// `drop_prepared_cover` restores `previous_bitmap` before deleting `bitmap`, so the delete is
/// not blocked by the bitmap still being selected into the DC.
struct PreparedCover {
    dc: isize,
    bitmap: isize,
    previous_bitmap: isize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

static PREPARED_COVER: std::sync::Mutex<Option<PreparedCover>> = std::sync::Mutex::new(None);

/// Gives back the surface a cover was drawn on: restores the DC's previously selected object,
/// then deletes the bitmap and finally its DC.
fn drop_prepared_cover(cover: Option<PreparedCover>) {
    use winapi::shared::windef::{HDC, HGDIOBJ};
    use winapi::um::wingdi::{DeleteDC, DeleteObject, SelectObject};

    if let Some(cover) = cover {
        // SAFETY: handles come from an owned `PreparedCover` created by `create_dib` (non-null)
        // and this is their single destroy site. `previous_bitmap` is the `SelectObject` result
        // recorded by the cover's builder; 0 (null) and -1 (`HGDI_ERROR`) are skipped as invalid.
        // Restoring it deselects `bitmap` so `DeleteObject` can free it; the `SelectObject`
        // return (the now-discarded bitmap) is intentionally ignored. The DC is deleted last.
        unsafe {
            if cover.previous_bitmap != 0 && cover.previous_bitmap != -1 {
                SelectObject(cover.dc as HDC, cover.previous_bitmap as HGDIOBJ);
            }
            DeleteObject(cover.bitmap as *mut _);
            DeleteDC(cover.dc as HDC);
        }
    }
}

/// Hands the frame that covers the next placement to the window procedure.
///
/// The picture is drawn here, while the viewer is still showing its own frame, and not between
/// that frame and the new rectangle: drawn there, it would be part of the transition itself.
pub fn set_pending_cover(
    rect: crate::window_geometry::Rect,
    width: usize,
    height: usize,
    source_crop: Option<(i32, i32, i32, i32)>,
    cover: &[u32],
) {
    // The window is stood up before it is needed, so that creating it is not part of the
    // placement it is there to cover.
    let _ = ghost_window();
    if prepare_cover(rect, width, height, source_crop, cover) {
        return;
    }
    // A cover that could not be drawn must not leave an earlier prepared frame behind: it may
    // match this rectangle and would stand a stale picture over the placement.
    let mut prepared = PREPARED_COVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    drop_prepared_cover(prepared.take());
}

/// Whether a prepared screenshot cover exists for exactly this rectangle.
fn prepared_cover_matches(left: i32, top: i32, width: i32, height: i32) -> bool {
    PREPARED_COVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .is_some_and(|cover| {
            cover.left == left && cover.top == top && cover.width == width && cover.height == height
        })
}

/// Drops a prepared screenshot cover that is not being used.
fn discard_prepared_cover() {
    let mut prepared = PREPARED_COVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    drop_prepared_cover(prepared.take());
}

/// Presents an opaque 32-bit surface over its rectangle on the ghost window and gives the surface
/// back. This is the one place the opaque cover reaches the screen.
fn present_cover_surface(cover: PreparedCover) -> bool {
    use winapi::shared::windef::{POINT, SIZE};
    use winapi::um::wingdi::{AC_SRC_OVER, BLENDFUNCTION};
    use winapi::um::winuser::{
        GetDC, ReleaseDC, SetWindowPos, UpdateLayeredWindow, HWND_TOPMOST, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, ULW_OPAQUE,
    };

    let Some(ghost) = ghost_window() else {
        drop_prepared_cover(Some(cover));
        return false;
    };
    let (left, top, width, height) = (cover.left, cover.top, cover.width, cover.height);
    // SAFETY: `screen` is null-checked; `destination`/`size`/`origin`/`blend` are live locals with
    // the layout UpdateLayeredWindow expects, and the size passed is `cover.width x
    // cover.height`. `cover.dc` is a memory DC from `create_dib` with `cover.bitmap` selected
    // into it (both `prepare_cover` and `prepare_solid_cover` select it). `ghost` is the cached
    // ghost HWND; the cover is dropped after the call and `ReleaseDC` pairs with `GetDC(NULL)`.
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            drop_prepared_cover(Some(cover));
            return false;
        }
        let mut destination = POINT { x: left, y: top };
        let mut size = SIZE {
            cx: width,
            cy: height,
        };
        let mut origin = POINT { x: 0, y: 0 };
        let mut blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 0,
        };
        let drawn = UpdateLayeredWindow(
            ghost,
            screen,
            &mut destination,
            &mut size,
            cover.dc as winapi::shared::windef::HDC,
            &mut origin,
            0,
            &mut blend as *mut BLENDFUNCTION,
            ULW_OPAQUE,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
        drop_prepared_cover(Some(cover));
        if drawn == 0 {
            return false;
        }
        SetWindowPos(
            ghost,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        fs_trace("ghost", || {
            format!("covering ({left},{top}) {width}x{height}")
        });
        true
    }
}

/// Shows the cover built for this rectangle, and gives its surface back.
///
/// A cover built for another rectangle is dropped instead: it would stand in the wrong place.
fn show_prepared_cover(left: i32, top: i32, width: i32, height: i32) -> bool {
    let cover = {
        let mut prepared = PREPARED_COVER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prepared.take()
    };
    let Some(cover) = cover else {
        return false;
    };
    if cover.left != left || cover.top != top || cover.width != width || cover.height != height {
        drop_prepared_cover(Some(cover));
        fs_trace("ghost", || "dropped, the rectangle moved".to_string());
        return false;
    }
    present_cover_surface(cover)
}

/// Which cover a transition placement uses: the prepared screenshot when one is ready, else the
/// solid background fallback when allowed, else none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoverSource {
    Screenshot,
    SolidFallback,
}

fn cover_source_choice(
    screenshot_available: bool,
    allow_solid_fallback: bool,
) -> Option<CoverSource> {
    if screenshot_available {
        Some(CoverSource::Screenshot)
    } else if allow_solid_fallback {
        Some(CoverSource::SolidFallback)
    } else {
        None
    }
}

/// Packs a `COLORREF` (`0x00BBGGRR`) as an opaque top-down 32-bit DIB pixel (`0xFFRRGGBB`).
fn solid_cover_pixel(colorref: u32) -> u32 {
    let red = colorref & 0xFF;
    let green = (colorref >> 8) & 0xFF;
    let blue = (colorref >> 16) & 0xFF;
    0xFF00_0000 | (red << 16) | (green << 8) | blue
}

/// A solid opaque surface filled with the viewer's own background colour, alpha 255, whose
/// DIB is selected into the returned DC (as in `prepare_cover`) so `UpdateLayeredWindow`
/// presents the filled pixels.
fn prepare_solid_cover(width: i32, height: i32) -> Option<PreparedCover> {
    use winapi::um::wingdi::{DeleteDC, DeleteObject, SelectObject};
    use winapi::um::winuser::{GetDC, ReleaseDC};

    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: `screen` is null-checked and released before `created?`; `cover_bits` is the pixel
    // memory of the `width x height` top-down 32-bit DIB (`create_dib`), `count` is its exact
    // pixel count (both dimensions > 0 checked), so the slice fill is in bounds. `cover_bitmap`
    // is then selected into `cover_dc`: a null or `HGDI_ERROR` (-1) result deletes the bitmap
    // and DC before returning `None`; on success the DC, the selected bitmap and the returned
    // previous object are owned by the returned `PreparedCover` (restored/deleted on drop).
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return None;
        }
        let created = create_dib(screen, width, height);
        ReleaseDC(std::ptr::null_mut(), screen);
        let (cover_dc, cover_bitmap, cover_bits) = created?;
        let pixel = solid_cover_pixel(WINDOW_BACKGROUND.load(Ordering::Relaxed));
        let count = (width as usize) * (height as usize);
        std::slice::from_raw_parts_mut(cover_bits, count).fill(pixel);
        let previous = SelectObject(cover_dc, cover_bitmap as *mut _);
        if previous.is_null() || previous as isize == -1 {
            DeleteObject(cover_bitmap as *mut _);
            DeleteDC(cover_dc);
            return None;
        }
        Some(PreparedCover {
            dc: cover_dc as isize,
            bitmap: cover_bitmap as isize,
            previous_bitmap: previous as isize,
            left: 0,
            top: 0,
            width,
            height,
        })
    }
}

/// Shows the solid opaque background cover over `target` on the ghost window.
fn show_solid_cover(left: i32, top: i32, width: i32, height: i32) -> bool {
    let Some(mut cover) = prepare_solid_cover(width, height) else {
        return false;
    };
    cover.left = left;
    cover.top = top;
    fs_trace("ghost", || {
        format!("solid cover ({left},{top}) {width}x{height}")
    });
    present_cover_surface(cover)
}

/// Shows an opaque cover over a placement: the prepared screenshot if it matches this rectangle,
/// otherwise the solid background fallback when allowed. Never leaves the placement uncovered
/// while a cover is allowed and presentable.
fn show_cover_for_placement(
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    allow_solid_fallback: bool,
) -> bool {
    let screenshot_available = prepared_cover_matches(left, top, width, height);
    match cover_source_choice(screenshot_available, allow_solid_fallback) {
        Some(CoverSource::Screenshot) => {
            if show_prepared_cover(left, top, width, height) {
                return true;
            }
            if allow_solid_fallback {
                show_solid_cover(left, top, width, height)
            } else {
                false
            }
        }
        Some(CoverSource::SolidFallback) => {
            discard_prepared_cover();
            show_solid_cover(left, top, width, height)
        }
        None => {
            discard_prepared_cover();
            false
        }
    }
}

/// `covers_display` for a `window_geometry::Rect`.
pub fn rect_covers_display(rect: crate::window_geometry::Rect) -> bool {
    covers_display(rect.left, rect.top, rect.width(), rect.height())
}

/// True while an opaque cover is waiting for the frames that replace it.
pub fn resize_ghost_active() -> bool {
    let state = TRANSITION_CLOAK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.active && state.cover_shown
}

/// Takes the cover window off the screen.
fn hide_ghost_window() {
    let ghost = GHOST_WINDOW.load(Ordering::SeqCst);
    if ghost != 0 {
        use winapi::um::winuser::{ShowWindow, SW_HIDE};
        // SAFETY: `ghost` is the cached ghost HWND (non-null, stored only after
        // CreateWindowExW succeeded) and `ShowWindow` is handle-only.
        unsafe { ShowWindow(ghost as HWND, SW_HIDE) };
        fs_trace("ghost", || "hidden".to_string());
    }
}

/// A display's monitor rect, work-area rect and effective DPI (`dpi_x`, 96 when the query
/// fails), all in physical pixels.
#[derive(Clone, Copy)]
pub struct MonitorBox {
    pub monitor: RECT,
    pub work: RECT,
    pub dpi_x: u32,
}

pub fn window_rect(hwnd: HWND) -> Option<RECT> {
    use winapi::um::winuser::GetWindowRect;

    if hwnd.is_null() {
        return None;
    }
    // SAFETY: `rect` is a live local RECT; `GetWindowRect` writes at most one RECT and fails
    // safely (0) on an invalid HWND; `hwnd` is null-checked above.
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some(rect)
    }
}

pub fn set_window_rect(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) -> bool {
    use winapi::um::winuser::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    if hwnd.is_null() || w <= 0 || h <= 0 {
        return false;
    }
    // SAFETY: `SetWindowPos` takes handle/coordinate values only; a null `hwndInsertAfter` is
    // ignored under `SWP_NOZORDER`. `hwnd`/`w`/`h` were validated above.
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ) != 0
    }
}

/// The display nearest the physical point `(x, y)`.
///
/// Asks the display, never the window: a window carries the scale its process was told about,
/// and the display under the point is one question with one answer.
pub fn monitor_info_at(x: i32, y: i32) -> Option<MonitorBox> {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};

    // SAFETY: `MonitorFromPoint` takes a `POINT` by value (no pointers); a null result is
    // handled by `monitor_info`.
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor)
}

/// The display whose area has the largest intersection with `rect`, nearest when none does.
fn monitor_info_for_rect(rect: RECT) -> Option<MonitorBox> {
    use winapi::um::winuser::{MonitorFromRect, MONITOR_DEFAULTTONEAREST};

    // SAFETY: `MonitorFromRect` only reads the live local `rect`; a null result is handled by
    // `monitor_info`.
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor)
}

/// Queries `GetMonitorInfoW` + `GetDpiForMonitor(MDT_EFFECTIVE_DPI)` for `monitor`; falls back
/// to 96 dpi on any failure.
fn monitor_info(monitor: winapi::shared::windef::HMONITOR) -> Option<MonitorBox> {
    use winapi::um::shellscalingapi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use winapi::um::winuser::{GetMonitorInfoW, MONITORINFO};

    // SAFETY: `monitor` is null-checked; `info` is a zeroed `MONITORINFO` with `cbSize` set
    // before `GetMonitorInfoW` writes it; `dpi_x`/`dpi_y` are live stack `u32` out-params.
    unsafe {
        if monitor.is_null() {
            return None;
        }

        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }

        // GetDpiForMonitor returns S_OK (0) on success; failure or a zero dpi falls back to 96.
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        let dpi_x = match GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) {
            0 if dpi_x > 0 => dpi_x,
            _ => 96,
        };

        Some(MonitorBox {
            monitor: info.rcMonitor,
            work: info.rcWork,
            dpi_x,
        })
    }
}

/// The fullscreen target rect for a display the window has just moved to.
fn fullscreen_target_for(info: MonitorBox, uses_work_area: bool) -> crate::window_geometry::Rect {
    use crate::window_geometry::{fullscreen_target, Display, Rect};

    fullscreen_target(
        Display {
            monitor: Rect::new(
                info.monitor.left,
                info.monitor.top,
                info.monitor.right,
                info.monitor.bottom,
            ),
            work: Rect::new(
                info.work.left,
                info.work.top,
                info.work.right,
                info.work.bottom,
            ),
            dpi: info.dpi_x,
        },
        uses_work_area,
    )
}

/// Is the shell's taskbar set to auto-hide?
///
/// An auto-hide taskbar reserves no work area, so a fullscreen window that asks for the work
/// area would already cover the whole display: callers can treat the two as the same case.
/// A taskbar that is not auto-hide answers `false` and keeps its strip of the display.
pub fn taskbar_is_autohide() -> bool {
    use winapi::um::shellapi::{SHAppBarMessage, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA};

    // SAFETY: `data` is a zeroed `APPBARDATA` with `cbSize` set; `SHAppBarMessage(ABM_GETSTATE)`
    // reads the struct header and writes the state into it synchronously.
    unsafe {
        let mut data: APPBARDATA = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
        let state = SHAppBarMessage(ABM_GETSTATE, &mut data);
        (state as u32 & ABS_AUTOHIDE) != 0
    }
}

pub fn is_window_maximized(hwnd: HWND) -> bool {
    use winapi::um::winuser::IsZoomed;

    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `IsZoomed` is a handle-only query; null was filtered above.
    unsafe { IsZoomed(hwnd) != 0 }
}

/// The active window, or the foreground one when nothing is active.
pub fn active_window_handle() -> HWND {
    active_or_foreground_window()
}

struct RaiseSearch<'a> {
    title: &'a str,
    process_id: u32,
    found: HWND,
}

/// `EnumWindows` callback: matches `RaiseSearch::title` among `RaiseSearch::process_id`
/// windows; returns 0 to stop enumeration on a match.
// SAFETY: `lparam` is the live `&mut RaiseSearch` passed by our `EnumWindows` callers and is
// valid for the synchronous enumeration; `GetWindowTextW` writes at most `buffer.len()` u16s
// into the local buffer.
unsafe extern "system" fn find_titled_window(hwnd: HWND, lparam: LPARAM) -> i32 {
    use winapi::um::winuser::{GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId};

    let search = &mut *(lparam as *mut RaiseSearch);
    let mut process_id: UINT = 0;
    GetWindowThreadProcessId(hwnd, &mut process_id);
    if process_id != search.process_id {
        return 1;
    }

    let length = GetWindowTextLengthW(hwnd);
    if length <= 0 {
        return 1;
    }
    let mut buffer: Vec<u16> = vec![0; length as usize + 1];
    let written = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    if written <= 0 {
        return 1;
    }
    if String::from_utf16_lossy(&buffer[..written as usize]) == search.title {
        search.found = hwnd;
        return 0;
    }
    1
}

/// Handle of this process's own top-level window with `title`, if it exists.
///
/// Used to read a side window's real rectangle: the OS knows where the window stands — including
/// the monitor it was dragged to — before any cached geometry does.
pub fn find_process_window(title: &str) -> Option<HWND> {
    use winapi::um::winuser::EnumWindows;

    let mut search = RaiseSearch {
        title,
        process_id: std::process::id(),
        found: std::ptr::null_mut(),
    };
    // SAFETY: `search` is a live local passed by pointer as lparam to `find_titled_window`,
    // which runs synchronously inside `EnumWindows` and only touches `search`. The returned
    // HWND is copied out of `search` after the call.
    unsafe {
        EnumWindows(
            Some(find_titled_window),
            &mut search as *mut RaiseSearch as LPARAM,
        );
    }
    (!search.found.is_null()).then_some(search.found)
}

/// Raises one of this process's own windows to the top of the z-order without activating it.
///
/// Opening a file from the Stash updates the viewer behind it; the Stash must stay on top while
/// the keyboard focus stays where the user left it, so the raise is `SWP_NOACTIVATE`.
pub fn raise_process_window_without_focus(title: &str) -> bool {
    use winapi::um::winuser::{
        EnumWindows, SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    let mut search = RaiseSearch {
        title,
        process_id: std::process::id(),
        found: std::ptr::null_mut(),
    };
    // SAFETY: same `&mut RaiseSearch` lparam contract as `find_process_window`;
    // `search.found` is null-checked before `SetWindowPos`, which takes only handle/flag values.
    unsafe {
        EnumWindows(
            Some(find_titled_window),
            &mut search as *mut RaiseSearch as LPARAM,
        );
        if search.found.is_null() {
            return false;
        }
        SetWindowPos(
            search.found,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != 0
    }
}

/// Sets or clears `WS_EX_TOOLWINDOW`, which is what keeps a parked window out of the taskbar
/// and out of Alt+Tab while it stands off the desktop.
fn set_tool_window_style(hwnd: HWND, tool_window: bool) {
    use winapi::um::winuser::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };

    if hwnd.is_null() {
        return;
    }
    // SAFETY: `GetWindowLongPtrW`/`SetWindowLongPtrW(GWL_EXSTYLE)` are handle/style-value
    // calls with no pointers; `hwnd` is null-checked above.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let style = if tool_window {
            (style | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize)
        } else {
            style & !(WS_EX_TOOLWINDOW as isize)
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
    }
}

/// Moves a window just outside the virtual desktop without hiding it.
///
/// A hidden window stops receiving redraws on Windows, and with them the frames the Settings and
/// Stash windows are drawn in (they are immediate viewports of this window's `update`). Keeping
/// `WS_VISIBLE` offscreen keeps the loop running and those windows alive; the tool-window style
/// keeps the parked window out of the taskbar and Alt+Tab meanwhile.
///
/// Also DWM-cloaked: a display topology change can otherwise expose a visible-but-offscreen
/// window on a display. An existing cloak from another owner is left untouched (only cloaks
/// when `!is_window_cloaked`).
pub fn park_window_offscreen(hwnd: HWND) -> bool {
    use winapi::um::winuser::{
        GetSystemMetrics, SetWindowPos, SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };

    if hwnd.is_null() {
        return false;
    }
    if !is_window_cloaked(hwnd) {
        let _ = set_window_cloaked(hwnd, true);
    }
    // Right of the *whole* virtual desktop, not right of the display the window is on: a
    // monitor standing to its right would otherwise catch the parked window, which is what made
    // closing the viewer throw it onto the second monitor instead of out of sight.
    // SAFETY: `GetSystemMetrics` is a pure index query with no pointers.
    let (x, y) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN)
                .saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN))
                .saturating_add(40),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        )
    };

    set_tool_window_style(hwnd, true);
    // SAFETY: `SetWindowPos` takes handle/coordinate values only (a null `hwndInsertAfter` is
    // ignored under `SWP_NOZORDER`); `hwnd` is null-checked at the top.
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) != 0
    }
}

/// True while the window is minimized (`IsIconic`).
pub fn is_window_minimized(hwnd: HWND) -> bool {
    use winapi::um::winuser::IsIconic;

    // SAFETY: `IsIconic` is a handle-only query; null is filtered before the call.
    !hwnd.is_null() && unsafe { IsIconic(hwnd) != 0 }
}

/// Undoes `park_window_offscreen`: the window belongs on the taskbar again, and the caller puts
/// it back where it was.
pub fn unpark_window_offscreen(hwnd: HWND) -> bool {
    use winapi::um::winuser::{
        SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };

    if hwnd.is_null() {
        return false;
    }
    set_tool_window_style(hwnd, false);
    // SAFETY: `SetWindowPos` handle/flag values only; no pointers; `hwnd` null-checked above.
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) != 0
    }
}

/// True while `scale_change_wndproc` is writing the restored size back: callers that would
/// position the window themselves must wait for it to finish.
pub fn is_scale_restore_in_flight() -> bool {
    RESTORE_IN_FLIGHT.load(Ordering::SeqCst)
}

static RESTORE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// True once after the guard restored a size across a scale change; cleared on read.
/// The app scales its own zoom/offset by the same ratio, which keeps the rendered image
/// the same physical size as the window it is in.
pub fn take_scale_restore_event() -> bool {
    SCALE_RESTORED.swap(false, Ordering::SeqCst)
}

static SCALE_RESTORED: AtomicBool = AtomicBool::new(false);

/// True while the app itself is putting the window into borderless fullscreen: the scale guard
/// must then leave the OS's resize alone, because the app writes the full display rect itself.
static FULLSCREEN_TARGET: AtomicBool = AtomicBool::new(false);

/// Whether that borderless fullscreen target covers only the display's work area (windowed
/// fullscreen with a visible taskbar) instead of the whole display. Kept in step with
/// `fullscreen_target_rect` so the DPI handler places the same rect the normal request does.
static FULLSCREEN_USES_WORK_AREA: AtomicBool = AtomicBool::new(false);

/// Arms (or disarms) the scale guard for an app-driven borderless fullscreen placement;
/// disarming clears the work-area flag too.
pub fn set_fullscreen_guard(active: bool) {
    FULLSCREEN_TARGET.store(active, Ordering::SeqCst);
    if !active {
        FULLSCREEN_USES_WORK_AREA.store(false, Ordering::SeqCst);
    }
}

/// True while the app holds the viewer in borderless fullscreen with an explicit target rect.
pub fn fullscreen_target_active() -> bool {
    FULLSCREEN_TARGET.load(Ordering::SeqCst)
}

/// Records whether the armed fullscreen target is the work area rather than the whole display.
pub fn set_fullscreen_uses_work_area(uses_work_area: bool) {
    FULLSCREEN_USES_WORK_AREA.store(uses_work_area, Ordering::SeqCst);
}

/// True while `scale_change_wndproc` handles a `WM_DPICHANGED` message, including the nested
/// move/resize messages the OS-scaled `CallWindowProcW` and the guard's own placement cause.
///
/// The chord geometry helpers leave the rectangle alone while it is set: the DPI handler writes
/// the final rect once, and adopting or reverting the OS-scaled rect in between put the old-size
/// or centre-cropped window back on screen.
static IN_DPI_CHANGE: AtomicBool = AtomicBool::new(false);

fn in_dpi_change() -> bool {
    IN_DPI_CHANGE.load(Ordering::SeqCst)
}

/// The single final rectangle `WM_DPICHANGED` is placing the window on, read by the nested
/// `WM_WINDOWPOSCHANGING` messages winit's own `SetWindowPos` generates.
static DPI_TARGET_RECT: std::sync::Mutex<Option<crate::window_geometry::Rect>> =
    std::sync::Mutex::new(None);

/// The physical rectangle a floating zoom session is settling the main window onto under the
/// zoom stage. While set, a `WM_DPICHANGED` triggered by that placement must preserve this
/// exact rectangle instead of recomputing a stale chord/settled target.
static ZOOM_SETTLE_TARGET_RECT: std::sync::Mutex<Option<crate::window_geometry::Rect>> =
    std::sync::Mutex::new(None);

pub fn set_zoom_settle_target_rect(rect: Option<crate::window_geometry::Rect>) {
    *ZOOM_SETTLE_TARGET_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = rect;
}

fn zoom_settle_target_rect() -> Option<crate::window_geometry::Rect> {
    *ZOOM_SETTLE_TARGET_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn dpi_target_rect() -> Option<crate::window_geometry::Rect> {
    *DPI_TARGET_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sets `IN_DPI_CHANGE` and `DPI_TARGET_RECT` for the duration of a `WM_DPICHANGED` handler,
/// restoring the previous values (nesting-safe) on every exit path.
struct DpiChangeGuard {
    was_active: bool,
    previous_target: Option<crate::window_geometry::Rect>,
}

impl DpiChangeGuard {
    fn enter(target: Option<crate::window_geometry::Rect>) -> Self {
        let was_active = IN_DPI_CHANGE.swap(true, Ordering::SeqCst);
        let previous_target = {
            let mut slot = DPI_TARGET_RECT
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::replace(&mut *slot, target)
        };
        Self {
            was_active,
            previous_target,
        }
    }
}

impl Drop for DpiChangeGuard {
    fn drop(&mut self) {
        {
            let mut slot = DPI_TARGET_RECT
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = self.previous_target;
        }
        IN_DPI_CHANGE.store(self.was_active, Ordering::SeqCst);
    }
}

static PREVIOUS_WNDPROC: AtomicIsize = AtomicIsize::new(0);

// ── Native move/resize loop ─────────────────────────────────────────────────────────────

/// Set from `WM_ENTERSIZEMOVE` to `WM_EXITSIZEMOVE` (also cleared by the proc's
/// `WM_NCLBUTTONDOWN` cancellation path if the drag never enters the loop): the OS owns the
/// window rect, geometry passes stand aside, and per-step notifications are suppressed until
/// `WM_EXITSIZEMOVE` forwards one synthetic `WM_WINDOWPOSCHANGED` at the resting rect.
static IN_NATIVE_SIZE_MOVE: AtomicBool = AtomicBool::new(false);

/// Set before this app posts the `WM_NCLBUTTONDOWN(HTCAPTION)` that starts a native window drag,
/// cleared at `WM_EXITSIZEMOVE` (or by the proc's cancellation paths if the post never reaches
/// the move loop). winit's own `dragging` marker stays false on this path, so the end of the move
/// loop owes egui the `WM_LBUTTONUP` winit would otherwise post.
static NATIVE_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set when a `WM_SIZE` arrives inside the current native move loop: a real resize (or a
/// `WM_DPICHANGED` rect change) needs frames again, so `WM_PAINT` forwarding resumes at once.
static NATIVE_MOVE_SAW_SIZE: AtomicBool = AtomicBool::new(false);

/// True while Windows' modal move/size loop owns the window's rectangle (`IN_NATIVE_SIZE_MOVE`)
/// or a native drag this app started is in flight (`NATIVE_DRAG_ACTIVE` also covers the gap
/// between the posted `WM_NCLBUTTONDOWN` and `WM_ENTERSIZEMOVE`).
pub fn is_native_size_move_active() -> bool {
    IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire) || NATIVE_DRAG_ACTIVE.load(Ordering::Acquire)
}

/// Packs two signed coordinates into the `POINTS` layout `WM_NCLBUTTONDOWN` expects in its
/// `lparam`: `x` in the low signed word, `y` in the high signed word. Unlike a pointer to a
/// stack `POINTS` (which goes stale before a posted message is dispatched), the value travels
/// with the message, and negative multi-monitor coordinates survive the round trip.
#[inline]
fn pack_points_lparam(x: i32, y: i32) -> LPARAM {
    let x = x as i16 as u16 as isize;
    let y = y as i16 as u16 as isize;
    (x | (y << 16)) as LPARAM
}

/// Whether a `WM_WINDOWPOSCHANGED` this proc sees belongs to an active native move loop and
/// changes only the position (`SWP_NOSIZE` set). Those are the per-step notifications the app
/// suppresses so the compositor can move the window at the display's refresh rate without the
/// render loop painting a frame per OS step; size changes (e.g. DPI-driven) still reach winit.
#[inline]
fn should_suppress_moved_during_native_drag(in_native_size_move: bool, flags: u32) -> bool {
    in_native_size_move && (flags & winapi::um::winuser::SWP_NOSIZE) != 0
}

/// Whether a `WM_PAINT` (or `WM_ERASEBKGND`) this proc sees belongs to a pure native move:
/// inside the OS move loop and no `WM_SIZE` seen yet, so the window is only being translated.
/// The retained DX12 swapchain surface moves with the window; forwarding the paint would run
/// a full app frame per OS step and cap the drag at the app's frame rate instead of the
/// display's refresh rate.
#[inline]
fn should_suppress_paint_during_native_drag(in_native_size_move: bool, saw_size: bool) -> bool {
    in_native_size_move && !saw_size
}

/// Cap on distinct `(flags, suppressed)` samples kept per drag's diag summary.
const NATIVE_DRAG_FLAG_CAP: usize = 8;

#[derive(Clone, Copy, Debug)]
struct DragFlagSample {
    flags: u32,
    suppressed: bool,
}

/// Message counts for one native move loop, filled only while `RIV_DIAG` is enabled and printed
/// once at `WM_EXITSIZEMOVE`.
#[derive(Debug)]
struct NativeDragStats {
    started: Instant,
    wpc_suppressed: u32,
    wpc_forwarded: u32,
    wm_move: u32,
    wm_size: u32,
    wm_mousemove: u32,
    wm_paint: u32,
    wm_paint_suppressed: u32,
    flags: Vec<DragFlagSample>,
}

impl NativeDragStats {
    fn new(started: Instant) -> Self {
        Self {
            started,
            wpc_suppressed: 0,
            wpc_forwarded: 0,
            wm_move: 0,
            wm_size: 0,
            wm_mousemove: 0,
            wm_paint: 0,
            wm_paint_suppressed: 0,
            flags: Vec::with_capacity(NATIVE_DRAG_FLAG_CAP),
        }
    }

    fn record_windowposchanged(&mut self, flags: u32, suppressed: bool) {
        if suppressed {
            self.wpc_suppressed += 1;
        } else {
            self.wpc_forwarded += 1;
        }
        if self.flags.len() < NATIVE_DRAG_FLAG_CAP
            && !self
                .flags
                .iter()
                .any(|entry| entry.flags == flags && entry.suppressed == suppressed)
        {
            self.flags.push(DragFlagSample { flags, suppressed });
        }
    }
}

/// Drag-loop telemetry for `scale_change_wndproc`, touched only while `RIV_DIAG` is on and a
/// native move loop is running.
static NATIVE_DRAG_STATS: std::sync::Mutex<Option<NativeDragStats>> = std::sync::Mutex::new(None);

/// Applies `update` to the in-flight drag stats; callers check `diag::enabled()` first.
#[inline]
fn note_native_drag(update: impl FnOnce(&mut NativeDragStats)) {
    if let Some(stats) = NATIVE_DRAG_STATS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_mut()
    {
        update(stats);
    }
}

/// Starts a native window drag through Windows' modal move loop (`WM_NCLBUTTONDOWN` with
/// `HTCAPTION`), which lets the compositor move the window at the display's refresh rate
/// instead of one app frame at a time. `NATIVE_DRAG_ACTIVE` is set before the post and cleared
/// by the proc at `WM_EXITSIZEMOVE` or on its cancellation paths; a second call while it is set
/// returns `true` without rechecking the window or posting again. Returns `false` for a
/// null/iconic window, a primary button that is not down, or a failed post — in the failed-post
/// case a button already released still gets its `WM_LBUTTONUP` posted.
pub fn start_native_window_drag(hwnd: HWND) -> bool {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{
        GetAsyncKeyState, GetCursorPos, GetWindowLongPtrW, IsIconic, PostMessageW, ReleaseCapture,
        GWL_STYLE, HTCAPTION, VK_LBUTTON, WM_NCLBUTTONDOWN, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_THICKFRAME,
    };

    // SAFETY: handle-only query; `hwnd` is null-filtered by the short-circuit, and a stale HWND
    // makes `IsIconic` return 0 (treated as not iconic).
    if hwnd.is_null() || unsafe { IsIconic(hwnd) } != 0 {
        return false;
    }
    // SAFETY: argument-only global key-state query (no pointers); bit 15 (`0x8000`) is the
    // physical down state of the primary mouse button.
    if unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) == 0 } {
        return false;
    }
    if NATIVE_DRAG_ACTIVE.swap(true, Ordering::AcqRel) {
        return true;
    }
    // SAFETY: handle + index read (no pointers); returns the style as `isize` or 0 on a dead
    // handle, in which case the post below fails and clears `NATIVE_DRAG_ACTIVE`.
    let mut style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 };
    if (style & WS_THICKFRAME) != 0 {
        // Safety net: winit rewrites the whole `GWL_STYLE` from its flags on `set_visible`,
        // minimize/restore and DPI changes, putting the sizing border back; with it set, the
        // posted `HTCAPTION` press turns into Windows 11 Aero Snap.
        strip_thick_frame(hwnd);
        // SAFETY: same handle + index read as above, re-read after `strip_thick_frame` so the
        // diag line reports the style actually posted against.
        style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 };
    }
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a live local `POINT` written by `GetCursorPos` before it is read;
    // `ReleaseCapture` takes no arguments and only releases capture owned by this thread (no-op
    // otherwise); `PostMessageW` queues an integer-only message to `hwnd` (coordinates travel
    // by value in `lparam`, no pointers) and fails on a dead handle.
    let posted = unsafe {
        GetCursorPos(&mut pt) != 0 && {
            ReleaseCapture();
            PostMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                HTCAPTION as WPARAM,
                pack_points_lparam(pt.x, pt.y),
            ) != 0
        }
    };
    if crate::diag::enabled() {
        crate::diag::trace(
            "drag",
            &format!(
                "start hwnd=0x{:x} style=0x{:x} thick={} maxbox={} caption={} cursor=({},{}) post_ok={}",
                hwnd as usize,
                style,
                (style & WS_THICKFRAME) != 0,
                (style & WS_MAXIMIZEBOX) != 0,
                (style & WS_CAPTION) != 0,
                pt.x,
                pt.y,
                posted
            ),
        );
    }
    if !posted {
        NATIVE_DRAG_ACTIVE.store(false, Ordering::Release);
        // SAFETY: argument-only global key-state query; bit 15 is the current primary-button
        // state.
        if unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) == 0 } {
            // SAFETY: `hwnd` is the non-null window this call started on; the callee only reads
            // the cursor and posts an integer-only `WM_LBUTTONUP` to it.
            unsafe { post_left_button_up_at_cursor(hwnd) };
        }
        return false;
    }
    true
}

/// Posts the `WM_LBUTTONUP` egui expects at the end of a native move loop this app started:
/// winit only posts it from `WM_EXITSIZEMOVE` when its own `dragging` flag is set, which
/// `StartDrag` sets and this path does not. The coordinates are the cursor's client position so
/// the release lands where the pointer actually is after the window stopped moving; `lparam` 0
/// (client origin) is the fallback when either cursor query fails.
// SAFETY: `hwnd` must be a live window handle (callers pass the window the drag started on);
// the body only queries the cursor and posts an integer-only `WM_LBUTTONUP`, and a dead handle
// just makes the post fail.
unsafe fn post_left_button_up_at_cursor(hwnd: HWND) {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{GetCursorPos, PostMessageW, ScreenToClient, WM_LBUTTONUP};

    let mut pt = POINT { x: 0, y: 0 };
    let lparam = if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
        pack_client_lparam(pt.x, pt.y)
    } else {
        0
    };
    PostMessageW(hwnd, WM_LBUTTONUP, 0, lparam);
}

// ── Win+arrow chords ───────────────────────────────────────────────────────────────────

/// The clock every chord stamp shares: milliseconds since the first query.
///
/// The window procedure and the frame code both read the stamps, so they need one monotonic
/// origin rather than a per-call `Instant::now()`.
fn chord_clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// When a Win-held window change was last seen or made by this app; 0 before the first chord.
static LAST_WIN_CHORD_MS: AtomicU64 = AtomicU64::new(0);

/// Is a Windows key physically down right now?
///
/// The state is read from the machine, not from this thread's message queue: the chords are
/// handled between messages, and the queue copy only reflects what was already dispatched.
pub fn win_key_down() -> bool {
    use winapi::um::winuser::{GetAsyncKeyState, VK_LWIN, VK_RWIN};

    // SAFETY: both are argument-only global key-state queries (no handles or pointers); bit 15
    // (`0x8000`) is the physical down state of the left/right Windows key.
    unsafe {
        (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0
    }
}

fn shift_key_down() -> bool {
    use winapi::um::winuser::{GetAsyncKeyState, VK_SHIFT};

    // SAFETY: argument-only global key-state query; bit 15 is the physical down state of the
    // generic Shift key (either side).
    unsafe { (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 }
}

fn note_win_chord() {
    LAST_WIN_CHORD_MS.store(chord_clock_ms().max(1), Ordering::SeqCst);
}

fn win_chord_just_seen(within_ms: u64) -> bool {
    let stamped = LAST_WIN_CHORD_MS.load(Ordering::SeqCst);
    stamped != 0 && chord_clock_ms().saturating_sub(stamped) < within_ms
}

/// True while Windows, not this app, owns the viewer's rectangle: the Win key is physically down
/// (`win_key_down`) or a chord was stamped/made by this app < 400ms ago (`win_chord_just_seen`).
///
/// Win+arrow chords are the shell's: Win+Shift+Left/Right moves the window to the neighbour
/// display, Win+Left/Right snaps it, and the shell sends the app nothing. Every geometry pass
/// (floating clamp, autosize, scale guard, maximize answer) must stand aside while that is in
/// flight or it puts the window back a frame later — the bug that made Win+Shift+arrow moves
/// never arrive. The 400ms tail covers the frames after key release, when the shell's rect has
/// not reached egui yet.
pub fn shell_owns_window_rect() -> bool {
    win_key_down() || win_chord_just_seen(400)
}

/// Stamped when a chord move is carried to the neighbour display, or when a redirected placement
/// already landed on the target (`settle_chord`).
static LAST_CARRY_MS: AtomicU64 = AtomicU64::new(0);

/// True for `within_ms` after this proc carried the window for a chord.
///
/// Mid-chord the app leaves the window's rectangle to the shell, but a chord this proc carried is
/// settled as far as the app is concerned: the shell is not going to write a rectangle for it any
/// more, so the geometry passes may size the window for its new display immediately instead of
/// waiting for the keys to come up.
pub fn chord_carried_recently(within_ms: u64) -> bool {
    let stamped = LAST_CARRY_MS.load(Ordering::SeqCst);
    stamped != 0 && chord_clock_ms().saturating_sub(stamped) < within_ms
}

/// True once this proc has carried the chord of the key press still in flight.
static CHORD_MOVED_ON_PRESS: AtomicBool = AtomicBool::new(false);

/// The rectangle the chord in flight began on, read by the window procedure.
///
/// The shell writes its own placement mid-press, and that placement is redirected before it is
/// applied; the display to redirect to is the one next to where the chord began, so the placement
/// has to be measured against that rectangle and not against the live one — which the redirect
/// itself is changing.
static CHORD_ANCHOR: std::sync::Mutex<Option<crate::window_geometry::Rect>> =
    std::sync::Mutex::new(None);

fn set_chord_anchor(anchor: Option<crate::window_geometry::Rect>) {
    let mut slot = CHORD_ANCHOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = anchor;
}

fn chord_anchor() -> Option<crate::window_geometry::Rect> {
    *CHORD_ANCHOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Moves a window without touching its size, its place in the z-order or the focus.
// SAFETY: `hwnd` must be a live window handle (or null, which fails harmlessly); `SetWindowPos`
// takes only a handle, integer coordinates and flags and may target a window owned by another
// thread. `SWP_NOZORDER` makes the null `hwndInsertAfter` unused.
unsafe fn set_window_position(hwnd: HWND, x: i32, y: i32) -> bool {
    use winapi::um::winuser::{SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER};

    SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        x,
        y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    ) != 0
}

/// Whether a chord placement for `window` must be routed to the UI thread through
/// `WM_PLACE_RECT` (covered) instead of written directly from the watcher thread.
///
/// The main viewer's chord moves are covered transitions: only the UI thread may show the
/// layered ghost, cloak the window and arm the reveal. Side windows are moved with plain
/// `SetWindowPos`, which is thread-safe and never touches ghost APIs.
fn chord_placement_must_post_to_ui(window: HWND, main_viewer: Option<HWND>) -> bool {
    !window.is_null() && main_viewer.is_some_and(|main| main == window)
}

/// Moves a window for a chord, routing the main viewer's placement through the covered
/// `WM_PLACE_RECT` path on the UI thread.
fn move_chord_window_to(hwnd: HWND, x: i32, y: i32) -> bool {
    if chord_placement_must_post_to_ui(hwnd, installed_viewer_hwnd()) {
        let Some(now) = window_rect(hwnd) else {
            return false;
        };
        let rect = crate::window_geometry::Rect::new(
            x,
            y,
            x + (now.right - now.left),
            y + (now.bottom - now.top),
        );
        return post_window_rect(hwnd, rect, true);
    }
    // SAFETY: `hwnd` is the caller's window handle and the callee passes it straight to
    // `SetWindowPos` with no pointers; `SWP_NOACTIVATE` leaves focus untouched.
    unsafe { set_window_position(hwnd, x, y) }
}

/// Places a window on an exact rectangle for a chord, routing the main viewer's placement
/// through the covered `WM_PLACE_RECT` path on the UI thread.
fn place_chord_window_rect(hwnd: HWND, rect: crate::window_geometry::Rect, cover: bool) -> bool {
    if chord_placement_must_post_to_ui(hwnd, installed_viewer_hwnd()) {
        post_window_rect(hwnd, rect, cover)
    } else {
        set_window_rect(hwnd, rect.left, rect.top, rect.width(), rect.height())
    }
}

/// Restores a window to its maximized/restored state for the chord watcher, routing the main
/// viewer through the covered `WM_NATIVE_WINDOW_STATE` path on the UI thread.
fn restore_chord_window_state(
    hwnd: HWND,
    maximize: bool,
    restore_target: Option<crate::window_geometry::Rect>,
) -> bool {
    if chord_placement_must_post_to_ui(hwnd, installed_viewer_hwnd()) {
        let target = if maximize {
            native_maximize_target(hwnd)
        } else {
            restore_target
        };
        return target.is_some_and(|target| post_native_window_state(hwnd, maximize, target, None));
    }
    set_window_maximized(hwnd, maximize)
}

/// The position the window belongs at after a chord from `from` towards `direction`.
fn neighbour_position(from: crate::window_geometry::Rect, direction: i32) -> Option<(i32, i32)> {
    let monitors = monitor_rects();
    let current = crate::window_geometry::display_for_window_centre(from)?.monitor;
    crate::window_geometry::adjacent_display_position(&monitors, current, from, direction)
}

fn rect_from_winapi(rect: RECT) -> crate::window_geometry::Rect {
    crate::window_geometry::Rect::new(rect.left, rect.top, rect.right, rect.bottom)
}

fn winapi_rect_from(rect: crate::window_geometry::Rect) -> RECT {
    RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// The arrow the chord in flight is holding, if any.
fn chord_direction() -> Option<i32> {
    use winapi::um::winuser::{GetAsyncKeyState, VK_LEFT, VK_RIGHT};

    // SAFETY: argument-only global key-state queries for both arrow keys; bit 15 is the
    // physical down state.
    unsafe {
        if (GetAsyncKeyState(VK_LEFT as i32) as u16 & 0x8000) != 0 {
            Some(-1)
        } else if (GetAsyncKeyState(VK_RIGHT as i32) as u16 & 0x8000) != 0 {
            Some(1)
        } else {
            None
        }
    }
}

/// Where the window in the chord in flight belongs: the neighbour of the display the chord began
/// on, using that rectangle rather than the live one so every placement in one press agrees.
fn chord_target_position(hwnd: HWND) -> Option<(i32, i32)> {
    if FULLSCREEN_TARGET.load(Ordering::SeqCst) || !shift_key_down() || !win_key_down() {
        return None;
    }
    let direction = chord_direction()?;
    let from = chord_anchor().or_else(|| window_rect(hwnd).map(rect_from_winapi))?;
    neighbour_position(from, direction)
}

/// The display a Win+Shift+arrow chord in flight is heading to, from the chord's anchor and the
/// arrow key held.
fn chord_destination_info() -> Option<MonitorBox> {
    if !shift_key_down() || !win_key_down() {
        return None;
    }
    let direction = chord_direction()?;
    let from = chord_anchor()?;
    let monitors = monitor_rects();
    let destination =
        crate::window_geometry::chord_destination_monitor(&monitors, from, direction)?;
    monitor_info_for_rect(winapi_rect_from(destination))
}

/// The final rectangle a Win+Shift+arrow placement should land on, when a chord is in flight;
/// `None` outside a chord or for a native-maximized fullscreen window (the OS owns its rect).
///
/// Borderless fullscreen lands on the destination display's fullscreen target; a floating window
/// keeps the chord anchor's physical size at the neighbour position, so no placement in one press
/// carries the shell's scaled or straddled rectangle.
fn chord_placement_target(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    if FULLSCREEN_TARGET.load(Ordering::SeqCst) {
        if is_window_maximized(hwnd) {
            return None;
        }
        let destination = chord_destination_info()?;
        return Some(fullscreen_target_for(
            destination,
            FULLSCREEN_USES_WORK_AREA.load(Ordering::SeqCst),
        ));
    }
    let (x, y) = chord_target_position(hwnd)?;
    let (width, height) = chord_anchor()
        .map(|rect| (rect.width(), rect.height()))
        .filter(|(width, height)| *width > 0 && *height > 0)
        .or_else(|| {
            window_rect(hwnd).map(|rect| (rect.right - rect.left, rect.bottom - rect.top))
        })?;
    Some(crate::window_geometry::Rect::new(
        x,
        y,
        x + width,
        y + height,
    ))
}

/// Does the chord in flight land on another display than the one its anchor sits on?
fn chord_crosses_display(hwnd: HWND) -> bool {
    let from = chord_anchor().or_else(|| window_rect(hwnd).map(rect_from_winapi));
    let Some(from) = from else {
        return false;
    };
    let monitors = monitor_rects();
    let Some(current) = crate::window_geometry::monitor_covering_centre(&monitors, from) else {
        return false;
    };
    let Some(destination) = chord_destination_info() else {
        return false;
    };
    let Some(to) = crate::window_geometry::monitor_covering_centre(
        &monitors,
        rect_from_winapi(destination.monitor),
    ) else {
        return false;
    };
    current != to
}

// ── Transition cloak ────────────────────────────────────────────────────────────────

/// Final frames painted at the target rectangle before the cloak is removed.
const TRANSITION_PAINTED_FRAMES: u32 = 2;

/// Hard cap on a covered transition: even if no final frame ever lands on the target, the reveal
/// is forced after this long (above the 120ms pending-layout timeouts so a slow layout can land).
const TRANSITION_CLOAK_CAP: std::time::Duration = std::time::Duration::from_millis(250);

/// How long one uncloaked frame is waited for underneath the opaque ghost before it is hidden.
const GHOST_UNCLOAK_HOLD: std::time::Duration = std::time::Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoveredTransitionPhase {
    /// An opaque cover is on screen, and (when we own it) `main_hwnd` is cloaked behind it.
    CloakedBehindCover,
    /// We uncloaked `main_hwnd` underneath the still-visible opaque ghost and wait for one frame.
    UncloakedUnderGhost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoveredTransitionStep {
    Wait,
    /// Flush, then uncloak `main_hwnd` underneath the opaque ghost.
    UncloakUnderGhost,
    /// Flush, then hide the ghost (the frame painted uncloaked is on screen).
    HideGhost,
    /// Hide the ghost and drop the tracker without uncloaking (external owner owns the cloak).
    ReleaseWithoutUncloak,
}

/// A covered transition: cross-monitor chord hop, DPI change, app fullscreen toggle, native
/// maximize/restore, or any other placement behind the opaque ghost. The main window is only
/// ever cloaked behind a cover already shown and flushed.
#[derive(Clone, Copy, Debug)]
struct TransitionCloakState {
    active: bool,
    generation: u64,
    target: crate::window_geometry::Rect,
    armed_at: Option<std::time::Instant>,
    /// The target placement has been applied (or observed on the live window).
    placed: bool,
    painted_at_target: u32,
    last_frame_ready: bool,
    /// True only when this tracker called `set_window_cloaked(hwnd, true)` itself: startup, exit
    /// and the floating zoom stage own the cloak their own way and must never be uncloaked here.
    owns_cloak: bool,
    cover_shown: bool,
    /// Set when `UncloakUnderGhost` is chosen; from then on the tracker is in the second reveal
    /// phase.
    uncloak_at: Option<std::time::Instant>,
    painted_at_uncloak: u32,
    /// Last observed external-owner state, for the `WM_GHOST_DOWN` safety handler.
    external_owner: bool,
}

impl TransitionCloakState {
    const INACTIVE: Self = Self {
        active: false,
        generation: 0,
        target: crate::window_geometry::Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        armed_at: None,
        placed: false,
        painted_at_target: 0,
        last_frame_ready: false,
        owns_cloak: false,
        cover_shown: false,
        uncloak_at: None,
        painted_at_uncloak: 0,
        external_owner: false,
    };

    /// Counts the frame just laid out when it is final for the transition and its live window
    /// rectangle has reached the target within 2px.
    fn note_frame(&mut self, frame_ready: bool, rect_matches: bool) {
        self.last_frame_ready = frame_ready && rect_matches;
        if transition_cloak_frame_counts(frame_ready, rect_matches) {
            self.painted_at_target = self.painted_at_target.saturating_add(1);
        }
    }

    /// Plans one reveal step and records the phase change. When `UncloakUnderGhost` is chosen
    /// the caller flushes and uncloaks; when `HideGhost`/`ReleaseWithoutUncloak` is chosen the
    /// caller hides the ghost and the tracker is inactive.
    fn plan_step(
        &mut self,
        now: std::time::Instant,
        rect_matches: bool,
        external_owner: bool,
        window_visible: bool,
    ) -> CoveredTransitionStep {
        if !self.active {
            return CoveredTransitionStep::Wait;
        }
        self.external_owner = external_owner;
        let elapsed_cap = self
            .armed_at
            .is_some_and(|at| now.saturating_duration_since(at) >= TRANSITION_CLOAK_CAP);
        let phase = if self.uncloak_at.is_some() {
            CoveredTransitionPhase::UncloakedUnderGhost
        } else {
            CoveredTransitionPhase::CloakedBehindCover
        };
        let painted_since_uncloak = self.painted_at_target > self.painted_at_uncloak;
        let uncloak_elapsed = self
            .uncloak_at
            .is_some_and(|at| now.saturating_duration_since(at) >= GHOST_UNCLOAK_HOLD);
        let action = covered_transition_step_decision(
            phase,
            self.placed,
            rect_matches,
            self.last_frame_ready,
            self.painted_at_target,
            elapsed_cap,
            self.owns_cloak,
            external_owner,
            window_visible,
            painted_since_uncloak,
            uncloak_elapsed,
        );
        match action {
            CoveredTransitionStep::UncloakUnderGhost => {
                self.uncloak_at = Some(now);
                self.painted_at_uncloak = self.painted_at_target;
            }
            CoveredTransitionStep::HideGhost | CoveredTransitionStep::ReleaseWithoutUncloak => {
                self.active = false;
            }
            CoveredTransitionStep::Wait => {}
        }
        action
    }
}

/// A frame counts only when it is final and the live rect is already at the target (within 2px).
fn transition_cloak_frame_counts(frame_ready: bool, rect_matches: bool) -> bool {
    frame_ready && rect_matches
}

/// Whether the main window may be cloaked behind an opaque cover: only when the cover is already
/// on screen, the window is visible, no other owner holds the cloak (startup/exit/zoom stage),
/// and the floating zoom stage is not active.
fn may_cloak_behind_cover(
    cover_shown: bool,
    window_visible: bool,
    already_cloaked: bool,
    zoom_session_active: bool,
) -> bool {
    cover_shown && window_visible && !already_cloaked && !zoom_session_active
}

/// Decides the next step of a covered transition. An external cloak owner always wins
/// (`ReleaseWithoutUncloak`). Phase one waits for placed + rect match + final frame +
/// `TRANSITION_PAINTED_FRAMES` painted frames (or the hard cap), then uncloaks under the ghost
/// only when this tracker owns the cloak and the window is visible; phase two hides the ghost on
/// the first uncloaked painted frame, the hold timeout, or the cap.
#[allow(clippy::too_many_arguments)]
fn covered_transition_step_decision(
    phase: CoveredTransitionPhase,
    placed: bool,
    rect_matches: bool,
    frame_ready: bool,
    painted_at_target: u32,
    elapsed_cap: bool,
    owns_cloak: bool,
    external_owner: bool,
    window_visible: bool,
    painted_since_uncloak: bool,
    uncloak_elapsed: bool,
) -> CoveredTransitionStep {
    if external_owner {
        return CoveredTransitionStep::ReleaseWithoutUncloak;
    }
    match phase {
        CoveredTransitionPhase::CloakedBehindCover => {
            let ready = placed
                && rect_matches
                && frame_ready
                && painted_at_target >= TRANSITION_PAINTED_FRAMES;
            if !ready && !elapsed_cap {
                return CoveredTransitionStep::Wait;
            }
            if owns_cloak && window_visible {
                CoveredTransitionStep::UncloakUnderGhost
            } else {
                CoveredTransitionStep::ReleaseWithoutUncloak
            }
        }
        CoveredTransitionPhase::UncloakedUnderGhost => {
            if painted_since_uncloak || uncloak_elapsed || elapsed_cap {
                CoveredTransitionStep::HideGhost
            } else {
                CoveredTransitionStep::Wait
            }
        }
    }
}

/// True only when a `WM_GHOST_DOWN` carries the active tracker's exact generation.
fn ghost_down_matches_generation(active_generation: Option<u64>, posted_generation: u64) -> bool {
    active_generation.is_some_and(|generation| generation == posted_generation)
}

/// On a safety timeout, only uncloak a cloak this tracker applied itself, while no external
/// owner has taken over and the window is still visible.
fn safety_timeout_uncloaks(owns_cloak: bool, external_owner: bool, window_visible: bool) -> bool {
    owns_cloak && !external_owner && window_visible
}

static TRANSITION_CLOAK: std::sync::Mutex<TransitionCloakState> =
    std::sync::Mutex::new(TransitionCloakState::INACTIVE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrossMonitorCloakArm {
    Retarget,
    CloakAndArm,
    Skip,
}

/// Whether a placement/DPI change should cloak, retarget, or leave the window's cloak alone.
///
/// `already_armed` always wins (`Retarget`); otherwise only a visible, uncloaked window with no
/// zoom session gets `CloakAndArm`. A window another owner already cloaked (startup preroll,
/// exit, or the floating zoom stage) is never taken over: the tracker only ever uncloaks a cloak
/// it applied itself.
fn cross_monitor_cloak_arm_decision(
    already_armed: bool,
    window_visible: bool,
    already_cloaked: bool,
    zoom_session_active: bool,
) -> CrossMonitorCloakArm {
    if already_armed {
        return CrossMonitorCloakArm::Retarget;
    }
    if window_visible && !already_cloaked && !zoom_session_active {
        CrossMonitorCloakArm::CloakAndArm
    } else {
        CrossMonitorCloakArm::Skip
    }
}

/// Starts the `WM_GHOST_DOWN` safety timer for a cover generation. Stale timers carry an older
/// generation and can never hide a newer cover.
fn spawn_ghost_down_safety_thread(hwnd: HWND, generation: u64) {
    if hwnd.is_null() {
        return;
    }
    let window = hwnd as usize;
    std::thread::spawn(move || {
        std::thread::sleep(GHOST_DOWN_SAFETY_DELAY);
        // SAFETY: `window` is the HWND captured as `usize` before the thread spawned;
        // `PostMessageW` carries only integer wparam/lparam (no pointers) and fails harmlessly
        // on a destroyed handle; a recycled HWND with another generation is ignored by
        // `handle_safety_ghost_down`.
        unsafe {
            winapi::um::winuser::PostMessageW(
                window as HWND,
                WM_GHOST_DOWN,
                generation as WPARAM,
                0,
            );
        }
    });
}

/// Installs the covered-transition tracker for a cover that is already on screen (and, when
/// `owns_cloak` is true, a main window already cloaked behind it). Never call this to arm a
/// cloak before showing a cover.
fn arm_covered_state(
    hwnd: HWND,
    target: crate::window_geometry::Rect,
    placed: bool,
    owns_cloak: bool,
    cover_shown: bool,
) -> u64 {
    let generation = GHOST_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let now = std::time::Instant::now();
    {
        let mut state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state = TransitionCloakState {
            active: true,
            generation,
            target,
            armed_at: Some(now),
            placed,
            painted_at_target: 0,
            last_frame_ready: false,
            owns_cloak,
            cover_shown,
            uncloak_at: None,
            painted_at_uncloak: 0,
            external_owner: false,
        };
    }
    spawn_ghost_down_safety_thread(hwnd, generation);
    generation
}

/// Shows the solid background cover over `target`, flushes, cloaks `main_hwnd` only behind that
/// cover (never an external owner's cloak), and arms the tracker. Returns false without changing
/// anything when the window is hidden, another owner holds the cloak, or the zoom stage is active.
fn begin_solid_covered_transition(hwnd: HWND, target: crate::window_geometry::Rect) -> bool {
    if hwnd.is_null() || target.width() <= 0 || target.height() <= 0 {
        return false;
    }
    let zoom_active = crate::windows_zoom_stage::is_zoom_session_active();
    let visible = is_window_visible(hwnd);
    let already_cloaked = is_window_cloaked(hwnd);
    if !matches!(
        cross_monitor_cloak_arm_decision(false, visible, already_cloaked, zoom_active),
        CrossMonitorCloakArm::CloakAndArm
    ) {
        return false;
    }
    if !show_solid_cover(target.left, target.top, target.width(), target.height()) {
        return false;
    }
    // SAFETY: `DwmFlush` takes no arguments or pointers and blocks this thread until DWM has
    // composed the pending cover update.
    unsafe { winapi::um::dwmapi::DwmFlush() };
    let mut owns_cloak = false;
    if may_cloak_behind_cover(true, visible, already_cloaked, zoom_active) {
        if set_window_cloaked(hwnd, true) {
            // SAFETY: `DwmFlush` is argument-free; waits for the cloak of the visible cover's
            // window to compose before the tracker arms.
            unsafe { winapi::um::dwmapi::DwmFlush() };
            owns_cloak = true;
        }
    }
    arm_covered_state(hwnd, target, false, owns_cloak, true);
    true
}

/// Arms the covered transition for a placement or DPI change landing on `target`, and for a
/// cloaked fullscreen exit whose final floating rectangle is `target`.
///
/// The cover is shown and flushed before the main window is cloaked. An already-armed tracker
/// retargets: a fresh cover is shown at the new rectangle under a new generation so a stale
/// safety timer cannot take it down, and the cloak is re-applied behind that cover if the
/// reveal had already uncloaked the main window.
pub fn arm_transition_cloak(hwnd: HWND, target: crate::window_geometry::Rect) {
    if hwnd.is_null() {
        return;
    }
    let already_armed = TRANSITION_CLOAK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .active;
    let zoom_active = crate::windows_zoom_stage::is_zoom_session_active();
    match cross_monitor_cloak_arm_decision(
        already_armed,
        is_window_visible(hwnd),
        is_window_cloaked(hwnd),
        zoom_active,
    ) {
        CrossMonitorCloakArm::Retarget => {
            if target.width() <= 0 || target.height() <= 0 {
                return;
            }
            if !show_solid_cover(target.left, target.top, target.width(), target.height()) {
                return;
            }
            // SAFETY: `DwmFlush` is argument-free; waits for the retargeted cover to compose
            // before the window is re-cloaked or the tracker re-armed.
            unsafe { winapi::um::dwmapi::DwmFlush() };
            let (was_uncloaked, owns_before) = {
                let state = TRANSITION_CLOAK
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                (state.uncloak_at.is_some(), state.owns_cloak)
            };
            let mut owns = owns_before;
            if was_uncloaked {
                let cloaked = set_window_cloaked(hwnd, true);
                if cloaked {
                    // SAFETY: `DwmFlush` is argument-free; waits for the re-applied cloak to
                    // compose before the tracker re-arms.
                    unsafe { winapi::um::dwmapi::DwmFlush() };
                }
                owns = cloaked;
            }
            let generation = GHOST_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
            let now = std::time::Instant::now();
            let still_active = {
                let mut state = TRANSITION_CLOAK
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.active {
                    *state = TransitionCloakState {
                        active: true,
                        generation,
                        target,
                        armed_at: Some(now),
                        placed: false,
                        painted_at_target: 0,
                        last_frame_ready: false,
                        owns_cloak: owns,
                        cover_shown: true,
                        uncloak_at: None,
                        painted_at_uncloak: 0,
                        external_owner: false,
                    };
                    true
                } else {
                    false
                }
            };
            if still_active {
                spawn_ghost_down_safety_thread(hwnd, generation);
                wake_for_covered_transition(hwnd);
            }
        }
        CrossMonitorCloakArm::CloakAndArm => {
            if begin_solid_covered_transition(hwnd, target) {
                wake_for_covered_transition(hwnd);
            }
        }
        CrossMonitorCloakArm::Skip => {}
    }
}

/// True while a covered transition (chord hop, DPI change, fullscreen toggle, native
/// maximize/restore, or app placement) is waiting for its final frame at the destination.
pub fn transition_cloak_active() -> bool {
    TRANSITION_CLOAK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .active
}

/// Counts the frame just laid out at the end of a frame when it is final for the transition and
/// the live window rectangle has reached `target` within 2px; also latches `placed` once the
/// live rect matches.
///
/// The counted frame is presented after this call; `step_transition_cloak` runs at the start of
/// the next frame, so the cloak is never removed before the counted frame is on screen.
pub fn note_transition_cloak_frame(hwnd: HWND, frame_ready: bool) {
    let mut state = TRANSITION_CLOAK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !state.active {
        return;
    }
    let rect_matches =
        window_rect(hwnd).is_some_and(|rect| rect_matches_within(rect, state.target, 2));
    if rect_matches && !state.placed {
        state.placed = true;
    }
    state.note_frame(frame_ready, rect_matches);
}

/// Steps a covered transition before a frame paints, after the previous frame was presented.
///
/// Phase one waits until the placement is at the target, two final frames are painted there, and
/// the hard cap has not expired; it then flushes and uncloaks `main_hwnd` underneath the opaque
/// ghost. Phase two waits one painted frame while uncloaked (or its short sub-timeout), flushes
/// again, and hides the ghost. `external_owner` (OR'ed with the live zoom-session check) means
/// startup, exit or the floating zoom stage owns the cloak: that tracker is released without
/// uncloaking it.
pub fn step_transition_cloak(hwnd: HWND, external_owner: bool) {
    let external = external_owner || crate::windows_zoom_stage::is_zoom_session_active();
    let window_visible = is_window_visible(hwnd);
    let action = {
        let mut state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.active {
            return;
        }
        let target = state.target;
        let rect_matches =
            window_rect(hwnd).is_some_and(|rect| rect_matches_within(rect, target, 2));
        if rect_matches && !state.placed {
            state.placed = true;
        }
        state.plan_step(
            std::time::Instant::now(),
            rect_matches,
            external,
            window_visible,
        )
    };
    match action {
        CoveredTransitionStep::Wait => {}
        CoveredTransitionStep::UncloakUnderGhost => {
            // SAFETY: `DwmFlush` is argument-free; waits for the last (counted) presented frame
            // to compose before the window is uncloaked underneath the ghost.
            unsafe { winapi::um::dwmapi::DwmFlush() };
            set_window_cloaked(hwnd, false);
        }
        CoveredTransitionStep::HideGhost => {
            // SAFETY: `DwmFlush` is argument-free; waits for the uncloaked frame to compose
            // before the ghost (the cover) is hidden.
            unsafe { winapi::um::dwmapi::DwmFlush() };
            hide_ghost_window();
        }
        CoveredTransitionStep::ReleaseWithoutUncloak => {
            hide_ghost_window();
        }
    }
}

/// Marks the active covered transition's target placement as applied.
fn mark_covered_transition_placed() {
    let mut state = TRANSITION_CLOAK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.active {
        state.placed = true;
    }
}

/// Wakes an idle viewer so the frame loop can step a covered transition to its reveal.
fn wake_for_covered_transition(hwnd: HWND) {
    crate::windows_zoom_stage::request_repaint_now();
    if !hwnd.is_null() {
        // SAFETY: `hwnd` is non-null (checked above); `InvalidateRect` takes a handle and a null
        // rect (whole client area, no out-params) and fails harmlessly on a dead handle.
        unsafe {
            winapi::um::winuser::InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}

/// Hides the ghost and drops the tracker without touching the main window's cloak (the exit path
/// owns the cloak from here).
pub fn cancel_covered_transition_keep_cloak() {
    {
        let mut state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state = TransitionCloakState::INACTIVE;
    }
    hide_ghost_window();
}

/// Ends a covered transition while the app stays on screen: uncloaks `main_hwnd` underneath the
/// still-covering ghost first, flushes DWM so the uncloaked window is composed, and only then
/// hides the ghost. Hiding the ghost first would expose one composed frame of desktop through a
/// still-cloaked main window in the cancel and WM_GHOST_DOWN safety paths.
fn reveal_before_hiding_ghost(
    uncloak: bool,
    uncloak_window: impl FnOnce(),
    flush: impl FnOnce(),
    hide_ghost: impl FnOnce(),
) {
    if uncloak {
        uncloak_window();
        flush();
    }
    hide_ghost();
}

/// Cancels a covered transition for minimize or zoom-stage takeover. Uncloaks `main_hwnd` only
/// when this tracker owns the cloak and no external owner is active, underneath the covering
/// ghost, before hiding the ghost.
pub fn cancel_covered_transition_uncloak(hwnd: HWND, external_owner: bool) {
    let (active, owns) = {
        let mut state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active = state.active;
        let owns = state.owns_cloak;
        *state = TransitionCloakState::INACTIVE;
        (active, owns)
    };
    let uncloak = active
        && owns
        && !external_owner
        && !crate::windows_zoom_stage::is_zoom_session_active()
        && !hwnd.is_null();
    reveal_before_hiding_ghost(
        uncloak,
        || {
            set_window_cloaked(hwnd, false);
        },
        // SAFETY: `DwmFlush` is argument-free; runs only after `set_window_cloaked(hwnd, false)`
        // when `uncloak` is true, so DWM composes the uncloaked window before the ghost hides.
        || unsafe {
            winapi::um::dwmapi::DwmFlush();
        },
        hide_ghost_window,
    );
}

/// Seeds a covered transition for unit tests that exercise cancellation before parking.
#[cfg(test)]
pub(crate) fn seed_test_transition_cloak(target: crate::window_geometry::Rect) {
    arm_covered_state(std::ptr::null_mut(), target, true, true, true);
}

/// Seeds a queued `WM_PLACE_RECT` for unit tests that exercise placement cleanup.
#[cfg(test)]
pub(crate) fn seed_test_posted_window_rect(rect: crate::window_geometry::Rect) {
    post_window_rect_into(&POSTED_RECT, rect, true, || true);
}

/// True while a `WM_PLACE_RECT` rectangle is queued for the next frame.
#[cfg(test)]
pub(crate) fn test_posted_window_rect_pending() -> bool {
    POSTED_RECT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
}

/// Handles the hard-cap `WM_GHOST_DOWN` safety message for the current cover generation.
fn handle_safety_ghost_down(hwnd: HWND, posted_generation: u64) {
    let active_generation = {
        let state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active.then_some(state.generation)
    };
    if !ghost_down_matches_generation(active_generation, posted_generation) {
        return;
    }
    let uncloak = {
        let mut state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let visible = is_window_visible(hwnd);
        let uncloak = safety_timeout_uncloaks(
            state.owns_cloak,
            state.external_owner || crate::windows_zoom_stage::is_zoom_session_active(),
            visible,
        );
        *state = TransitionCloakState::INACTIVE;
        uncloak
    };
    reveal_before_hiding_ghost(
        uncloak,
        || {
            set_window_cloaked(hwnd, false);
        },
        // SAFETY: `DwmFlush` is argument-free; runs only after uncloaking, so DWM composes the
        // uncloaked window before the ghost hides.
        || unsafe {
            winapi::um::dwmapi::DwmFlush();
        },
        hide_ghost_window,
    );
}

// ── Covered native maximize/restore ──────────────────────────────────────────────────

/// Set while the UI thread is inside a covered native window-state call, so a nested
/// `WM_SYSCOMMAND` cannot start a second covered transition. A plain global, not thread-local:
/// only `scale_change_wndproc` (UI thread) reads it. `CoveredCallGuard` swaps the previous bool
/// back on drop, so nesting is safe and the flag stays set until the outermost drop.
static COVERED_CALL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII toggler for `COVERED_CALL_ACTIVE`; restores the previous bool on drop.
struct CoveredCallGuard {
    was_active: bool,
}

impl CoveredCallGuard {
    fn enter() -> Self {
        Self {
            was_active: COVERED_CALL_ACTIVE.swap(true, Ordering::SeqCst),
        }
    }
}

impl Drop for CoveredCallGuard {
    fn drop(&mut self) {
        COVERED_CALL_ACTIVE.store(self.was_active, Ordering::SeqCst);
    }
}

/// What the window procedure should do with a `WM_SYSCOMMAND`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeSysCommand {
    /// Forward untouched (minimize, restore from minimized, already zoomed, a Win-held restore,
    /// or a nested covered call).
    Pass,
    /// Refuse the chord's maximize (Win+Up).
    RefuseMaximize,
    /// Cover, then let the OS maximize behind the cover.
    CoveredMaximize,
    /// Cover, then let the OS restore from maximized behind the cover.
    CoveredRestore,
}

/// Classifies a `WM_SYSCOMMAND` for the covered native transition handling.
///
/// Minimize and restore-from-minimized are left to the shell untouched; maximize and
/// restore-from-maximized are covered unless the call is already inside a covered transition.
/// With the Win key down, `SC_MAXIMIZE` is refused (the chord's Win+Up) and every other command
/// passes. The low four bits of `wparam` are masked (`& 0xFFF0`) as Windows does.
fn classify_syscommand(
    wparam: WPARAM,
    zoomed: bool,
    iconic: bool,
    win_key_down: bool,
    inside_covered_call: bool,
) -> NativeSysCommand {
    use winapi::um::winuser::{SC_MAXIMIZE, SC_RESTORE};

    if inside_covered_call {
        return NativeSysCommand::Pass;
    }
    let cmd = wparam & 0xFFF0;
    if cmd == SC_MAXIMIZE as WPARAM && win_key_down {
        return NativeSysCommand::RefuseMaximize;
    }
    if win_key_down {
        return NativeSysCommand::Pass;
    }
    if cmd == SC_MAXIMIZE as WPARAM && !zoomed {
        NativeSysCommand::CoveredMaximize
    } else if cmd == SC_RESTORE as WPARAM && zoomed && !iconic {
        NativeSysCommand::CoveredRestore
    } else {
        NativeSysCommand::Pass
    }
}

/// The work-area rectangle the window will occupy when maximized on the display it is on.
fn native_maximize_cover_target(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    let rect = window_rect(hwnd)?;
    let info = monitor_info_at((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)?;
    Some(rect_from_winapi(info.work))
}

/// The normal (restored) rectangle the OS keeps for the window, from `GetWindowPlacement`.
fn native_restore_cover_target(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    use winapi::um::winuser::{GetWindowPlacement, WINDOWPLACEMENT};

    if hwnd.is_null() {
        return None;
    }
    // SAFETY: `WINDOWPLACEMENT` is a plain POD struct of integers/`POINT`/`RECT`; an all-zero
    // value is valid and `length` is set on the next line.
    let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    // SAFETY: `hwnd` is null-checked above; `placement` is a live local with `length` already
    // set to its own byte size, as `GetWindowPlacement` requires, and is written synchronously.
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
        return None;
    }
    let rect = rect_from_winapi(placement.rcNormalPosition);
    if rect.width() <= 0 || rect.height() <= 0 {
        return None;
    }
    Some(rect)
}

/// Applies a native maximize/restore behind an opaque solid cover, flushing the cover and the
/// cloak before `ShowWindow`. If the window is hidden, another owner holds the cloak, or the
/// zoom stage is active, the OS call still runs but no cover or cloak is started here. `park`
/// (when given) is written before `ShowWindow` so `WM_GETMINMAXINFO` sees the parked centre, and
/// the window is forced onto `target` within 2px afterwards while still behind the cover.
fn apply_native_window_state_covered(
    hwnd: HWND,
    maximize: bool,
    target: crate::window_geometry::Rect,
    park: Option<crate::window_geometry::Rect>,
) {
    use winapi::um::winuser::{ShowWindow, SW_MAXIMIZE, SW_RESTORE};

    if hwnd.is_null() || target.width() <= 0 || target.height() <= 0 {
        return;
    }
    let zoom_active = crate::windows_zoom_stage::is_zoom_session_active();
    let window_visible = is_window_visible(hwnd);
    let already_cloaked = is_window_cloaked(hwnd);
    let our_cloak = {
        let state = TRANSITION_CLOAK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active && state.owns_cloak
    };
    let can_cover = window_visible && (!already_cloaked || our_cloak) && !zoom_active;
    let covered = if can_cover {
        let shown = show_solid_cover(target.left, target.top, target.width(), target.height());
        if shown {
            // SAFETY: `DwmFlush` is argument-free; waits for the cover to compose before the
            // cloak is applied.
            unsafe { winapi::um::dwmapi::DwmFlush() };
        }
        shown
    } else {
        discard_prepared_cover();
        false
    };
    let mut owns_cloak = false;
    if covered {
        if already_cloaked {
            owns_cloak = our_cloak && !zoom_active;
        } else if may_cloak_behind_cover(covered, window_visible, already_cloaked, zoom_active) {
            if set_window_cloaked(hwnd, true) {
                // SAFETY: `DwmFlush` is argument-free; waits for the cloak to compose before
                // arming the tracker around `ShowWindow`.
                unsafe { winapi::um::dwmapi::DwmFlush() };
                owns_cloak = true;
            }
        }
    }

    arm_fs_watch(1500);
    fs_trace("maximize", || {
        format!(
            "ShowWindow({}) zoomed={} parked={park:?} rect={:?}",
            if maximize {
                "SW_MAXIMIZE"
            } else {
                "SW_RESTORE"
            },
            is_window_maximized(hwnd),
            window_rect(hwnd).map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)),
        )
    });

    {
        let _covered = CoveredCallGuard::enter();
        let _restore = RestoreWriteGuard::enter();
        if let Some(park) = park {
            set_window_rect(hwnd, park.left, park.top, park.width(), park.height());
        }
        let cmd = if maximize { SW_MAXIMIZE } else { SW_RESTORE };
        // SAFETY: `hwnd` is non-null (checked at entry) and still the caller's window;
        // `ShowWindow` takes a handle and an SW_* command with no pointers. It runs on the UI
        // thread inside `CoveredCallGuard`/`RestoreWriteGuard`, so nested `WM_SYSCOMMAND`/
        // `WM_SIZE` messages land while the guards are held.
        unsafe {
            ShowWindow(hwnd, cmd);
        }
        // The anchor rectangle is what the app expects to return to; the OS may put the restored
        // window somewhere else, so land it on the covered target while it is still behind the
        // cover (replacing the old async `OuterPosition` reassert).
        let matches = window_rect(hwnd).is_some_and(|rect| rect_matches_within(rect, target, 2));
        if !matches {
            set_window_rect(
                hwnd,
                target.left,
                target.top,
                target.width(),
                target.height(),
            );
        }
    }
    if covered {
        let _ = arm_covered_state(hwnd, target, true, owns_cloak, true);
        wake_for_covered_transition(hwnd);
    }
}

/// Applies a native maximize/restore to the window now, behind the solid cover. Used when posting
/// the deferred message fails; the normal path is `post_native_window_state`.
pub fn apply_native_window_state_now(
    hwnd: HWND,
    maximize: bool,
    target: crate::window_geometry::Rect,
    park: Option<crate::window_geometry::Rect>,
) {
    apply_native_window_state_covered(hwnd, maximize, target, park);
}

/// Posts a covered native maximize/restore for after the frame being drawn (overwrites any
/// pending request). Returns false and clears the queued request when `PostMessageW` fails.
pub fn post_native_window_state(
    hwnd: HWND,
    maximize: bool,
    target: crate::window_geometry::Rect,
    park: Option<crate::window_geometry::Rect>,
) -> bool {
    use winapi::um::winuser::PostMessageW;

    if hwnd.is_null() || target.width() <= 0 || target.height() <= 0 {
        return false;
    }
    {
        let mut posted = POSTED_NATIVE_WINDOW_STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *posted = Some(NativeWindowStateRequest {
            maximize,
            target,
            park,
        });
    }
    arm_fs_watch(1500);
    fs_trace("place", || {
        format!(
            "posted native maximize={maximize} ({},{}) {}x{}",
            target.left,
            target.top,
            target.width(),
            target.height()
        )
    });
    // SAFETY: `hwnd` is non-null (checked at entry); `PostMessageW` queues an integer-only
    // message (no pointers) and returns 0 on a dead handle, in which case the stored request is
    // cleared below.
    let posted = unsafe { PostMessageW(hwnd, WM_NATIVE_WINDOW_STATE, 0, 0) != 0 };
    if !posted {
        *POSTED_NATIVE_WINDOW_STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
    posted
}

/// Drops a queued `WM_NATIVE_WINDOW_STATE` request so an in-flight post becomes a no-op.
pub fn clear_posted_native_window_state() {
    *POSTED_NATIVE_WINDOW_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Fallback cover target for a native maximize: the work area of the monitor nearest the
/// window's centre (used by the app's `request_native_maximize` handler after its own
/// display-derived rect). Pair with `native_restore_target` for restore.
pub fn native_maximize_target(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    native_maximize_cover_target(hwnd)
}

/// The restored rectangle the OS will return the window to, used when the app has no anchor.
pub fn native_restore_target(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    native_restore_cover_target(hwnd)
}

/// Applies the native maximize/restore a `WM_NATIVE_WINDOW_STATE` message carries (takes and
/// clears the queued request; no-op when none is pending).
fn place_native_window_state(hwnd: HWND) {
    let request = POSTED_NATIVE_WINDOW_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(request) = request {
        apply_native_window_state_covered(hwnd, request.maximize, request.target, request.park);
    }
}

// ── DPI target planning ─────────────────────────────────────────────────────────────

/// The physical size a `WM_DPICHANGED` handler restores, and whether it came from the pre-move
/// authority (the chord anchor or the last settled rectangle) rather than the already-scaled
/// live rectangle, which is only a last resort.
fn dpi_preserved_size(
    anchor: Option<crate::window_geometry::Rect>,
    settled: Option<crate::window_geometry::Rect>,
    live: Option<crate::window_geometry::Rect>,
    chord_in_flight: bool,
) -> Option<((i32, i32), bool)> {
    let valid = |rect: crate::window_geometry::Rect| rect.width() > 0 && rect.height() > 0;
    let anchor = anchor.filter(|rect| valid(*rect));
    let settled = settled.filter(|rect| valid(*rect));
    let live = live.filter(|rect| valid(*rect));

    // Mid-chord the chord's anchor is the window the chord began on. Outside a chord the last
    // settled rectangle is the pre-move authority; the live rectangle has usually already been
    // rescaled to the destination display's DPI by the time WM_DPICHANGED reaches us.
    if chord_in_flight {
        if let Some(anchor) = anchor {
            return Some(((anchor.width(), anchor.height()), true));
        }
    }
    if let Some(settled) = settled {
        return Some(((settled.width(), settled.height()), true));
    }
    if let Some(anchor) = anchor {
        return Some(((anchor.width(), anchor.height()), true));
    }
    live.map(|live| ((live.width(), live.height()), false))
}

/// The floating target rectangle for a `WM_DPICHANGED` change: the chord's own position when
/// one is in flight, else the OS suggestion's top-left clamped onto the suggested display's work
/// area (top and right edges, matching the geometry guard's existing policy).
fn dpi_floating_target(
    size: (i32, i32),
    chord_position: Option<(i32, i32)>,
    suggested_left_top: (i32, i32),
    suggested_work: Option<crate::window_geometry::Rect>,
) -> crate::window_geometry::Rect {
    let (width, height) = size;
    let (mut left, mut top) = chord_position.unwrap_or(suggested_left_top);
    if chord_position.is_none() {
        if let Some(work) = suggested_work {
            if top < work.top {
                top = work.top;
            }
            if left + width > work.right {
                left = work.right - width;
            }
        }
    }
    crate::window_geometry::Rect::new(left, top, left + width, top + height)
}

/// Does a live window rect match `target` within `tolerance` physical pixels (left, top,
/// width, height)?
fn rect_matches_within(now: RECT, target: crate::window_geometry::Rect, tolerance: i32) -> bool {
    (now.left - target.left).abs() <= tolerance
        && (now.top - target.top).abs() <= tolerance
        && (now.right - now.left - target.width()).abs() <= tolerance
        && (now.bottom - now.top - target.height()).abs() <= tolerance
}

/// Rewrites a placement to `target`, clearing the flags that would leave its move or size alone.
// SAFETY: `lparam` must come from a live `WM_WINDOWPOSCHANGING` message on the UI thread (0 is
// tolerated): a writable `WINDOWPOS*` valid for the duration of the call, with no aliasing
// references held across this write.
unsafe fn force_windowpos_rect(lparam: LPARAM, target: crate::window_geometry::Rect) {
    use winapi::um::winuser::{SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS};

    if lparam == 0 {
        return;
    }
    let pos = lparam as *mut WINDOWPOS;
    (*pos).x = target.left;
    (*pos).y = target.top;
    (*pos).cx = target.width();
    (*pos).cy = target.height();
    (*pos).flags &= !(SWP_NOMOVE | SWP_NOSIZE);
}

/// The single rectangle `WM_DPICHANGED` places, and whether the physical size was restored so
/// `SCALE_RESTORED` must be armed before winit's synchronous `WM_SIZE` frame consumes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DpiTarget {
    rect: crate::window_geometry::Rect,
    restored: bool,
    fullscreen: bool,
}

/// Computes the one final target for a `WM_DPICHANGED` message before winit runs, so every
/// placement inside `CallWindowProcW` can be forced to this rectangle in one shot.
///
/// A native-maximized window answers `None`: the OS owns a zoomed window's rectangle.
fn compute_dpi_target(
    hwnd: HWND,
    suggested: Option<RECT>,
    live: Option<RECT>,
) -> Option<DpiTarget> {
    if is_window_maximized(hwnd) {
        return None;
    }
    if FULLSCREEN_TARGET.load(Ordering::SeqCst) {
        let destination = chord_destination_info()
            .or_else(|| suggested.and_then(monitor_info_for_rect))
            .or_else(|| live.and_then(monitor_info_for_rect))?;
        let rect = fullscreen_target_for(
            destination,
            FULLSCREEN_USES_WORK_AREA.load(Ordering::SeqCst),
        );
        return Some(DpiTarget {
            rect,
            restored: true,
            fullscreen: true,
        });
    }

    let anchor = chord_anchor();
    let chord_in_flight =
        anchor.is_some() && (shell_owns_window_rect() || chord_carried_recently(700));
    let settled = settled_rect_for(hwnd);
    let live_rect = live.map(rect_from_winapi);
    let (size, preserved) = dpi_preserved_size(anchor, settled, live_rect, chord_in_flight)?;
    let chord_position = chord_target_position(hwnd);
    let suggested_left_top = suggested
        .map(rect_from_winapi)
        .or(live_rect)
        .map(|rect| (rect.left, rect.top))
        .unwrap_or((0, 0));
    let suggested_work = if chord_position.is_none() {
        monitor_info_at(
            suggested_left_top.0 + size.0 / 2,
            suggested_left_top.1 + size.1 / 2,
        )
        .map(|info| rect_from_winapi(info.work))
    } else {
        None
    };
    let rect = dpi_floating_target(size, chord_position, suggested_left_top, suggested_work);
    Some(DpiTarget {
        rect,
        restored: preserved,
        fullscreen: false,
    })
}

/// Chooses the rectangle a `WM_DPICHANGED` handler applies.
///
/// While a floating zoom session is settling the main window under the zoom stage, the zoom's
/// own target rectangle is authoritative: a chord anchor or settled rectangle from before the
/// zoom is stale and must never replace it. When no zoom session is active the normal geometry
/// calculation runs unchanged.
fn choose_dpi_target<F>(
    zoom_session_active: bool,
    zoom_target: Option<crate::window_geometry::Rect>,
    compute_normal: F,
) -> Option<DpiTarget>
where
    F: FnOnce() -> Option<DpiTarget>,
{
    if zoom_session_active {
        let rect = zoom_target?;
        if rect.width() <= 0 || rect.height() <= 0 {
            return None;
        }
        return Some(DpiTarget {
            rect,
            restored: false,
            fullscreen: false,
        });
    }
    compute_normal()
}

/// Rewrites the placement written for a Win+Shift+arrow before it is applied.
///
/// The shell's own placement leaves the window straddling the seam, and this app then carries it
/// a frame or two later: two placements, and the first one is visible as the window jumping into a
/// corner and back. A placement arrives as `WM_WINDOWPOSCHANGING`, before it reaches the screen,
/// so the whole rectangle is rewritten to the one the carry would write and the bad rectangle is
/// never shown.
// SAFETY: `lparam` must come from a live `WM_WINDOWPOSCHANGING` message (0 is tolerated and
// returns false) on the UI thread: a writable `WINDOWPOS*` valid for the call, with no
// aliasing references; `hwnd` is the window receiving the message.
unsafe fn redirect_chord_placement(hwnd: HWND, lparam: LPARAM) -> bool {
    use winapi::um::winuser::{SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS};

    // The DPI handler writes the whole rect itself once the window is rescaled; a nested
    // placement it generates is forced to that target in the caller instead.
    if lparam == 0 || in_dpi_change() {
        return false;
    }
    let Some(target) = chord_placement_target(hwnd) else {
        return false;
    };

    // A cross-display hop is cloaked before its placement lands, so the destination frame is
    // never composed at the old rectangle or mid-flight.
    if chord_crosses_display(hwnd) {
        arm_transition_cloak(hwnd, target);
    }

    let pos = lparam as *mut WINDOWPOS;
    let (width, height) = (target.width(), target.height());
    if (*pos).x == target.left
        && (*pos).y == target.top
        && (*pos).cx == width
        && (*pos).cy == height
    {
        return false;
    }

    crate::diag::trace(
        "chord",
        &format!(
            "placement ({},{}) {}x{} flags={:#x} redirected to ({},{}) {}x{}",
            (*pos).x,
            (*pos).y,
            (*pos).cx,
            (*pos).cy,
            (*pos).flags,
            target.left,
            target.top,
            width,
            height
        ),
    );
    (*pos).x = target.left;
    (*pos).y = target.top;
    (*pos).cx = width;
    (*pos).cy = height;
    (*pos).flags &= !(SWP_NOMOVE | SWP_NOSIZE);
    true
}

/// Win+Shift+Left/Right when the shell has left the chord to the window.
///
/// The shell performs the chord for windows it arranges and such a window never sees the arrow;
/// a window the shell declines (a frameless one covering a whole display, for instance) does, and
/// is then carried to the neighbour by hand. Returns true when the chord was consumed.
///
/// `key_up` is the release of the same press: it only acts when the press itself never arrived,
/// which is what a chord the shell half-consumed looks like. `repeat` is an auto-repeat and is
/// the same press, so it never moves the window a second time.
fn handle_win_chord_key(hwnd: HWND, vk: WPARAM, key_up: bool, repeat: bool) -> bool {
    use winapi::um::winuser::{VK_LEFT, VK_RIGHT};

    let key = vk as i32;
    let direction = if key == VK_LEFT as i32 {
        -1
    } else if key == VK_RIGHT as i32 {
        1
    } else {
        return false;
    };
    if !shift_key_down() || !win_key_down() {
        return false;
    }

    if key_up {
        // The end of a press this proc already honoured: nothing left to do.
        if CHORD_MOVED_ON_PRESS.swap(false, Ordering::SeqCst) {
            return true;
        }
        // The shell's own move lands while the keys are held, so a change stamped since the
        // press means the window has already gone where it should.
        if win_chord_just_seen(1500) {
            return false;
        }
    } else {
        if repeat {
            return CHORD_MOVED_ON_PRESS.load(Ordering::SeqCst);
        }
        // A window change stamped a moment ago is the shell's own move arriving first: doing it
        // again here would carry the window two displays over.
        if win_chord_just_seen(150) {
            return false;
        }
    }

    let Some(from) = window_rect(hwnd) else {
        return false;
    };
    let from = crate::window_geometry::Rect::new(from.left, from.top, from.right, from.bottom);
    let carried = carry_to_neighbour(hwnd, direction, from).is_some();
    if !carried {
        return false;
    }
    note_win_chord();
    if !key_up {
        CHORD_MOVED_ON_PRESS.store(true, Ordering::SeqCst);
    }
    true
}

/// The displays this desktop is made of, in physical pixels.
fn monitor_rects() -> Vec<crate::window_geometry::Rect> {
    let mut monitors: Vec<crate::window_geometry::Rect> = Vec::new();
    // SAFETY: null HDC/rect filters enumerate all displays; the callback runs synchronously on
    // this thread with `&mut monitors` as lparam, which stays exclusively borrowed for the
    // call and receives only copied `Rect` values.
    unsafe {
        winapi::um::winuser::EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect_monitor_rect),
            &mut monitors as *mut Vec<crate::window_geometry::Rect> as LPARAM,
        );
    }
    monitors
}

/// Carries the window to the display the chord is for — one display left (`direction < 0`) or
/// right of `from` — via `adjacent_display_position` (same size, offset clamped into the target
/// display). Returns the position written, or `None` when the window is already within 2px of it
/// (the shell or a redirected placement put it there), the rect is unreadable, or the post fails;
/// `settle_chord` still stamps the already-at-target case.
///
/// `from` is the rect the chord began on, not the live one: the shell has usually moved the
/// window already, and where it landed says nothing about the intended display. A window too
/// large for the neighbour is left straddling the seam with its centre on the old display, so
/// every geometry pass would drag it back; placing it on the destination display sticks.
fn carry_to_neighbour(
    hwnd: HWND,
    direction: i32,
    from: crate::window_geometry::Rect,
) -> Option<(i32, i32)> {
    let monitors = monitor_rects();
    let current = crate::window_geometry::display_for_window_centre(from)?.monitor;

    let (x, y) =
        crate::window_geometry::adjacent_display_position(&monitors, current, from, direction)?;

    // Judged by where the window is, not by the display under its centre: the shell's placement
    // can straddle the seam, and a fullscreen window the scale change resized can have its centre
    // on the display it is leaving. Either way the answer is the same position this would write.
    if let Some(now) = window_rect(hwnd) {
        if (now.left - x).abs() <= 2 && (now.top - y).abs() <= 2 {
            return None;
        }
    }
    if chord_placement_must_post_to_ui(hwnd, installed_viewer_hwnd()) {
        let Some(now) = window_rect(hwnd) else {
            return None;
        };
        let rect = crate::window_geometry::Rect::new(
            x,
            y,
            x + (now.right - now.left),
            y + (now.bottom - now.top),
        );
        let posted = post_window_rect(hwnd, rect, true);
        if posted {
            LAST_CARRY_MS.store(chord_clock_ms().max(1), Ordering::SeqCst);
        }
        return posted.then_some((x, y));
    }
    // SAFETY: `SetWindowPos` takes the window handle plus integer coordinates/flags (`null`
    // insert-after is unused under `SWP_NOZORDER`); callable from this watcher thread on any
    // live window and fails harmlessly on a dead handle.
    let moved = unsafe {
        winapi::um::winuser::SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            winapi::um::winuser::SWP_NOSIZE
                | winapi::um::winuser::SWP_NOZORDER
                | winapi::um::winuser::SWP_NOACTIVATE,
        ) != 0
    };
    if moved {
        LAST_CARRY_MS.store(chord_clock_ms().max(1), Ordering::SeqCst);
    }
    moved.then_some((x, y))
}

/// `EnumDisplayMonitors` callback: pushes the monitor's physical rect into the `Vec<Rect>`
/// passed as `lparam`, deduplicated; always returns 1 to continue enumeration.
// SAFETY: called synchronously by `EnumDisplayMonitors` on the enumerating thread with the live
// `&mut Vec<Rect>` passed as `lparam` (unique for the call); `_hdc`/`_clip` are ignored and
// `GetMonitorInfoW` writes into a live zeroed local `MONITORINFO` whose `cbSize` is set first.
unsafe extern "system" fn collect_monitor_rect(
    monitor: winapi::shared::windef::HMONITOR,
    _hdc: winapi::shared::windef::HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    use winapi::um::winuser::{GetMonitorInfoW, MONITORINFO};

    let monitors = &mut *(lparam as *mut Vec<crate::window_geometry::Rect>);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor, &mut info) == 0 {
        return 1;
    }
    let rect = crate::window_geometry::Rect::new(
        info.rcMonitor.left,
        info.rcMonitor.top,
        info.rcMonitor.right,
        info.rcMonitor.bottom,
    );
    if !monitors.contains(&rect) {
        monitors.push(rect);
    }
    1
}

/// Watches the chord's key states from outside the message queue.
///
/// The shell keeps Win+Shift+arrow to itself: a window it arranges never sees the arrow, and a
/// window it declines (a frameless one covering a display, for instance) may deliver nothing but
/// the release, so no message handler can tell the two cases apart. The key states can be read
/// without a message, and the window's own rectangle settles which case this was: a rectangle
/// that moved since the chord began means the shell carried the window itself.
///
/// The rectangle is sampled when the Windows key goes down — always before the shell acts — and
/// is brought up to date after each move, so repeated presses within one hold of the key work.
/// Only the first non-null call spawns the process-lifetime `win-chord-watch` thread (`STARTED`
/// is process-wide); a failed spawn is traced and never retried.
pub fn spawn_win_chord_watch(hwnd: HWND) {
    static STARTED: OnceLock<()> = OnceLock::new();

    if hwnd.is_null() || STARTED.set(()).is_err() {
        return;
    }
    let hwnd = hwnd as isize;
    let spawned = std::thread::Builder::new()
        .name("win-chord-watch".to_string())
        .spawn(move || win_chord_watch(hwnd as HWND));
    if spawned.is_err() {
        crate::diag::trace("chord", "watch thread failed to start");
    }
}

fn win_chord_watch(hwnd: HWND) {
    use winapi::um::winuser::{GetAsyncKeyState, VK_LEFT, VK_RIGHT, VK_UP};

    /// Fast enough to see a press land, cheap enough to run for the life of the process.
    const POLL: std::time::Duration = std::time::Duration::from_millis(12);
    /// How long the shell is given to make the move before this thread makes it.
    const SHELL_GRACE: std::time::Duration = std::time::Duration::from_millis(180);

    let arrow = || {
        // A chord with both arrows down has no direction: answer `None` for it.
        // SAFETY: argument-only global key-state query (no pointers); bit 15 is the physical
        // down state.
        let left = unsafe { (GetAsyncKeyState(VK_LEFT as i32) as u16 & 0x8000) != 0 };
        // SAFETY: same argument-only key-state query for the right arrow.
        let right = unsafe { (GetAsyncKeyState(VK_RIGHT as i32) as u16 & 0x8000) != 0 };
        match (left, right) {
            (true, false) => Some(-1),
            (false, true) => Some(1),
            _ => None,
        }
    };
    let rect = || {
        window_rect(hwnd).map(|rect| {
            crate::window_geometry::Rect::new(rect.left, rect.top, rect.right, rect.bottom)
        })
    };

    crate::diag::trace("chord", "watch started");

    let mut win_was_down = win_key_down();
    let mut arrow_was_down = arrow().is_some();
    // Any arrow the session sees, Up included: the chord's direction is not what matters here.
    let mut plain_was_down: Option<i32> = None;
    // A Win+arrow chord the keyboard hook cannot see: the shell takes the arrow before any
    // low-level hook is called, so the window is put back where it was instead of the key
    // being swallowed. `target` is the rectangle to return to, `zoomed` whether it was
    // maximized, and the instant is when the chord was pressed.
    let mut restore: Option<(HWND, crate::window_geometry::Rect, bool, Instant)> = None;
    let mut anchor_zoomed = false;
    // The app window the chord is on: the viewer, the stash or settings, whichever has focus.
    let mut chord_window = hwnd;
    // The rectangle the chord began on, and the move waiting for the shell to give up on it.
    let mut anchor: Option<crate::window_geometry::Rect> = None;
    let mut pending: Option<(i32, Instant)> = None;
    // Where the window came to rest after a chord, to tell whether anything moved it back.
    let mut after_chord: Option<(crate::window_geometry::Rect, Instant)> = None;
    // A move this thread made, to be re-asserted if a geometry pass puts the window back.
    let mut verify: Option<((i32, i32), Instant)> = None;
    // The rectangle last seen after the shell's own move, to tell when that move has landed.
    let mut settle_seen: Option<crate::window_geometry::Rect> = None;

    loop {
        std::thread::sleep(POLL);

        let win_down = win_key_down();
        // The rectangle the window rests on outside a chord, kept fresh here too: a window that
        // never receives a message (idle viewer) would otherwise hold a stale one.
        if !win_down && restore.is_none() {
            record_settled_rect(focused_app_window().unwrap_or(hwnd));
        }
        if win_down && !win_was_down {
            chord_window = focused_app_window().unwrap_or(hwnd);
            let rect_of_chord = window_rect(chord_window).map(|rect| {
                crate::window_geometry::Rect::new(rect.left, rect.top, rect.right, rect.bottom)
            });
            anchor = rect_of_chord;
            anchor_zoomed = is_window_maximized(chord_window);
            ANCHOR_ZOOMED.store(anchor_zoomed, Ordering::SeqCst);
            // The chord begins on this rectangle: it is what the window must come back to.
            record_settled_rect(chord_window);
            restore = None;
            set_chord_anchor(anchor);
            pending = None;
            crate::diag::trace("chord", &format!("windows key down anchor={anchor:?}"));
        } else if !win_down && win_was_down && pending.is_none() {
            anchor = None;
            set_chord_anchor(None);
        }
        win_was_down = win_down;
        let plain_arrow = [VK_LEFT, VK_RIGHT, VK_UP]
            .into_iter()
            // SAFETY: argument-only key-state query for the candidate VK (`*vk` is one of
            // `VK_LEFT`/`VK_RIGHT`/`VK_UP`); no pointers.
            .find(|vk| unsafe { (GetAsyncKeyState(*vk as i32) as u16 & 0x8000) != 0 });

        let plain_pressed = plain_arrow.is_some() && plain_was_down.is_none();
        plain_was_down = plain_arrow;

        let direction = arrow();
        let is_down = direction.is_some();
        let pressed = (is_down && !arrow_was_down) || plain_pressed;
        arrow_was_down = is_down;

        // Win+Left/Right/Up leave no trace in the keyboard hook, so the press is only visible
        // here. The window goes back to the rectangle the chord started on, every poll it is
        // somewhere else, so a snap the shell applies late is still undone.
        if pressed && plain_arrow.is_some() && win_down && !shift_key_down() && app_window_focused()
        {
            if let Some(target) = anchor {
                crate::diag::trace("chord", "snap chord pressed: holding the old rectangle");
                disable_window_transitions(chord_window);
                restore = Some((chord_window, target, anchor_zoomed, Instant::now()));
            }
        }
        if let Some((window, target, zoomed, since)) = restore {
            if is_main_viewer_window(window) {
                // A snap restore on the viewer is a covered placement: the watcher thread only
                // posts it onto the UI thread so the ghost, cloak and reveal run there.
                let zoomed_now = is_window_maximized(window);
                if zoomed != zoomed_now {
                    let _ = restore_chord_window_state(window, zoomed, Some(target));
                } else if !zoomed {
                    let width = target.width();
                    let height = target.height();
                    let elsewhere = window_rect(window).is_none_or(|now| {
                        (now.left - target.left).abs() > 2
                            || (now.top - target.top).abs() > 2
                            || (now.right - now.left - width).abs() > 2
                            || (now.bottom - now.top - height).abs() > 2
                    });
                    if elsewhere {
                        let _ = place_chord_window_rect(window, target, true);
                    }
                }
            } else {
                RESTORE_WRITE.store(true, Ordering::SeqCst);
                let zoomed_now = is_window_maximized(window);
                if zoomed && !zoomed_now {
                    set_window_maximized(window, true);
                } else if !zoomed && zoomed_now {
                    set_window_maximized(window, false);
                }
                if !zoomed {
                    let width = target.right - target.left;
                    let height = target.bottom - target.top;
                    let elsewhere = window_rect(window).is_none_or(|now| {
                        (now.left - target.left).abs() > 2
                            || (now.top - target.top).abs() > 2
                            || (now.right - now.left - width).abs() > 2
                            || (now.bottom - now.top - height).abs() > 2
                    });
                    if elsewhere {
                        set_window_rect(window, target.left, target.top, width, height);
                    }
                }
                RESTORE_WRITE.store(false, Ordering::SeqCst);
            }
            if since.elapsed() >= std::time::Duration::from_millis(700) {
                restore = None;
            }
        }

        if pressed && shift_key_down() && win_down {
            if let (Some(direction), Some(from)) = (direction, anchor) {
                pending = Some((direction, Instant::now()));
                settle_seen = None;
                crate::diag::trace("chord", &format!("arrow pressed direction={direction}"));
                // The window belongs on the neighbour display from the press, not from the
                // moment the shell gives up on its own placement: carrying it here means the
                // shell's rectangle arrives at a window that is already where it is going, and
                // nothing shows the window anywhere else on the way.
                if let Some((x, y)) = neighbour_position(from, direction) {
                    if move_chord_window_to(hwnd, x, y) {
                        LAST_CARRY_MS.store(chord_clock_ms().max(1), Ordering::SeqCst);
                        note_win_chord();
                        verify = Some(((x, y), Instant::now()));
                        crate::diag::trace("chord", &format!("carried on the press to ({x},{y})"));
                    }
                }
            }
        }

        // A move the shell made for another chord (Win+Left snapping, say) happened on its own:
        // the next press has to start from where the window is now. Only between presses, so a
        // move the shell is making for *this* press still shows up as one.
        if pending.is_none() && !is_down {
            if let (Some(before), Some(now)) = (anchor, rect()) {
                if (now.left - before.left).abs() > 2 || (now.top - before.top).abs() > 2 {
                    anchor = Some(now);
                    set_chord_anchor(anchor);
                }
            }
        }

        // A pass that listens to the rectangle egui still holds, or the OS's own answer to the
        // display scale change, can put the window back after it was carried. One look a moment
        // later, and one repeat of the move, is what makes the carry survive that.
        if let Some((position, since)) = verify {
            // Corrected on every poll, not only at the deadline: whatever writes the window
            // somewhere else — the shell's own placement, or a frame the app sent from a
            // rectangle it still holds — is undone before the next frame can show it.
            let arrived = rect().is_some_and(|now| {
                (now.left - position.0).abs() <= 2 && (now.top - position.1).abs() <= 2
            });
            if !arrived {
                crate::diag::trace(
                    "chord",
                    &format!("re-asserting the move to ({},{})", position.0, position.1),
                );
                if move_chord_window_to(hwnd, position.0, position.1) {
                    note_win_chord();
                }
            }
            if since.elapsed() >= std::time::Duration::from_millis(400) {
                verify = None;
            }
        }

        // A move that the geometry passes put back is invisible otherwise: the rectangle the
        // chord left behind is not where the window is a moment later.
        if let Some((rested, since)) = after_chord {
            if since.elapsed() >= std::time::Duration::from_millis(500) {
                after_chord = None;
                let now = rect();
                let moved = now.is_some_and(|now| {
                    (now.left - rested.left).abs() > 2 || (now.top - rested.top).abs() > 2
                });
                crate::diag::trace(
                    "chord",
                    &format!(
                        "half a second after the chord: now={:?} rested=({},{}) moved_back={moved}",
                        now.map(|rect| (rect.left, rect.top)),
                        rested.left,
                        rested.top,
                    ),
                );
            }
        }

        let Some((direction, since)) = pending else {
            settle_seen = None;
            continue;
        };
        // The shell's own placement lands within a frame or two of the press, and the window sits
        // where the shell dropped it until the grace runs out — visible as a jump into a corner
        // before the carry. A rectangle that stopped changing is the shell's answer already, so
        // settle on that instead of waiting out the whole grace; the verify pass still corrects
        // anything written after it.
        let shell_settled = match (anchor, rect()) {
            (Some(before), Some(now))
                if (now.left - before.left).abs() > 2 || (now.top - before.top).abs() > 2 =>
            {
                let stable = settle_seen == Some(now);
                settle_seen = Some(now);
                stable
            }
            _ => false,
        };
        // A press that lands before the grace ran out on the last one settles that one first:
        // taps of the chord come faster than the grace.
        if since.elapsed() >= SHELL_GRACE || pressed || shell_settled {
            settle_seen = None;
            pending = None;
            if let Some(before) = anchor {
                let (next, carried) = settle_chord(hwnd, direction, before, rect);
                anchor = next;
                set_chord_anchor(anchor);
                after_chord = anchor.map(|rect| (rect, Instant::now()));
                verify = carried.map(|position| (position, Instant::now()));
            }
        }
    }
}

/// Carries the window for one press of the chord, wherever the shell left it.
///
/// Returns the rectangle the next press is measured against, and — when the window had to be
/// carried — the position written, so the move can be re-asserted if a geometry pass puts the
/// window back.
fn settle_chord<F: Fn() -> Option<crate::window_geometry::Rect>>(
    hwnd: HWND,
    direction: i32,
    before: crate::window_geometry::Rect,
    rect: F,
) -> (Option<crate::window_geometry::Rect>, Option<(i32, i32)>) {
    let now = rect();
    let shell_moved = now
        .is_some_and(|now| (now.left - before.left).abs() > 2 || (now.top - before.top).abs() > 2);
    let display = |rect: Option<crate::window_geometry::Rect>| {
        rect.and_then(crate::window_geometry::display_for_window_centre)
            .map(|display| (display.monitor.left, display.monitor.top))
    };
    crate::diag::trace(
        "chord",
        &format!(
            "settle direction={direction} before=({},{}) now={:?} shell_moved={shell_moved} display={:?} was={:?}",
            before.left,
            before.top,
            now.map(|rect| (rect.left, rect.top)),
            display(now),
            display(Some(before)),
        ),
    );

    // The shell's own move is not accepted as the answer: it can leave the window straddling
    // the seam, and a window whose centre is still on the display it came from is one the app's
    // clamps and its fullscreen refit read as "not moved".
    let target = neighbour_position(before, direction);
    let carried = carry_to_neighbour(hwnd, direction, before);
    if carried.is_some() {
        note_win_chord();
        crate::diag::trace("chord", "carried the window to the neighbour display");
    } else if let (Some(target), Some(now)) = (target, rect()) {
        // A placement redirected before it reached the screen leaves the window already where the
        // carry would put it: nothing to write, but the chord is settled all the same — the app
        // may size the window for its new display instead of waiting for the keys to come up.
        if (now.left - target.0).abs() <= 2 && (now.top - target.1).abs() <= 2 {
            LAST_CARRY_MS.store(chord_clock_ms().max(1), Ordering::SeqCst);
        }
    }
    (rect(), carried)
}

/// Set by `WM_MOUSELEAVE`, cleared by the next `WM_MOUSEMOVE`, any button-down message, or
/// `sync_main_window_cursor_pos`. winit keeps its `last_position` cache across a leave (e.g.
/// while `zoom_hwnd` covered `main_hwnd`), so a stationary-cursor move or click after reveal
/// would be deduplicated and egui would miss it; the proc uses this flag to synthesize a
/// 1px-nudged `WM_MOUSEMOVE` before forwarding winit's message.
static MAIN_POINTER_GONE: AtomicBool = AtomicBool::new(false);

/// Native Win32 primary mouse button events captured directly on `main_hwnd` (in the proc, not
/// via winit) so floating-mode double-click detection works even when the cursor never moves a
/// single pixel after zoom. `client_pt` is the message's client coordinate and `screen_pt` is
/// `ClientToScreen` of it (cursor position fallback); `ctrl`/`shift`/`alt` are sampled from
/// `GetKeyState` at the down event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainPrimaryMouseEvent {
    PrimaryDown {
        screen_pt: (i32, i32),
        client_pt: (i32, i32),
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    PrimaryUp {
        screen_pt: (i32, i32),
        client_pt: (i32, i32),
    },
    OtherButtonDown,
}

/// Bounded FIFO (cap 64, oldest dropped) from `scale_change_wndproc` (UI thread) to the main
/// viewer's per-frame `drain_main_primary_mouse_events`.
static MAIN_PRIMARY_MOUSE_EVENTS: std::sync::Mutex<
    std::collections::VecDeque<MainPrimaryMouseEvent>,
> = std::sync::Mutex::new(std::collections::VecDeque::new());

fn push_main_primary_mouse_event(event: MainPrimaryMouseEvent) {
    let mut guard = MAIN_PRIMARY_MOUSE_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.len() >= 64 {
        guard.pop_front();
    }
    guard.push_back(event);
}

pub fn drain_main_primary_mouse_events() -> Vec<MainPrimaryMouseEvent> {
    let mut guard = MAIN_PRIMARY_MOUSE_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.drain(..).collect()
}

pub fn clear_main_primary_mouse_events() {
    let mut guard = MAIN_PRIMARY_MOUSE_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.clear();
}

/// Packs client `x`/`y` into a `WM_MOUSEMOVE` lparam: low/high 16-bit words, truncated like
/// `MAKELPARAM` (the receiving side unpacks them as signed `i16`, so negative coords survive).
#[inline]
fn pack_client_lparam(x: i32, y: i32) -> LPARAM {
    ((x as u16 as usize) | ((y as u16 as usize) << 16)) as LPARAM
}

/// Picks a client x one pixel away from `x` inside `[min_x, max_x_exclusive)` so winit's
/// `last_position` dedup cannot swallow the synthetic move; returns `x` for a 1px-wide client.
#[inline]
fn nudge_client_x(x: i32, min_x: i32, max_x_exclusive: i32) -> i32 {
    if x > min_x {
        x - 1
    } else if x + 1 < max_x_exclusive {
        x + 1
    } else {
        x
    }
}

/// Unpacks a client-space mouse-message `lparam` and converts it with `ClientToScreen`.
/// Returns `((screen_x, screen_y), (client_x, client_y))`; if the handle rejects the conversion
/// the screen point falls back to `GetCursorPos`, then to the raw client point.
// SAFETY: `hwnd` is only passed to `ClientToScreen` (a dead/foreign handle returns 0 and falls
// back to `GetCursorPos`); both write into live local `POINT`s, and `lparam` is a packed
// coordinate value, not a pointer.
unsafe fn client_lparam_to_screen_point(hwnd: HWND, lparam: LPARAM) -> ((i32, i32), (i32, i32)) {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{ClientToScreen, GetCursorPos};

    let cx = (lparam & 0xFFFF) as i16 as i32;
    let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    let mut screen = POINT { x: cx, y: cy };
    if ClientToScreen(hwnd, &mut screen) != 0 {
        ((screen.x, screen.y), (cx, cy))
    } else {
        let mut cursor = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) != 0 {
            ((cursor.x, cursor.y), (cx, cy))
        } else {
            ((cx, cy), (cx, cy))
        }
    }
}

/// Resynchronizes winit/egui's cursor position on `main_hwnd` after an overlay hides
/// (such as `zoom_hwnd`) or after `main_hwnd` resizes under a stationary cursor.
///
/// `winit` does not clear its `last_position` cache on `WM_MOUSELEAVE`, so a single `WM_MOUSEMOVE`
/// at the unchanged client coordinate would be deduplicated and leave `egui-winit`'s
/// `pointer_pos_in_points` as `None`. Delivering a 1px nudged move immediately followed by the
/// exact cursor coordinate **synchronously** (never `PostMessageW`, which Windows can coalesce)
/// forces `winit` to emit `CursorMoved` at the exact real position.
///
/// No-op when `hwnd` is null, either coordinate query fails, or the cursor is outside the client
/// rect. Goes straight to the previous proc via `CallWindowProcW` when `PREVIOUS_WNDPROC` is
/// installed (the subclass passes the message through unchanged), else `SendMessageW`. Clears
/// `MAIN_POINTER_GONE`.
pub fn sync_main_window_cursor_pos(hwnd: HWND) {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{
        CallWindowProcW, GetClientRect, GetCursorPos, ScreenToClient, SendMessageW, WM_MOUSEMOVE,
    };

    if hwnd.is_null() {
        return;
    }
    // SAFETY: must be called on the window's UI thread; `hwnd` is non-null and is the
    // subclassed viewer window; `PREVIOUS_WNDPROC` only ever holds the non-zero `GWLP_WNDPROC`
    // value read by `install_scale_change_guard` (a `winit` proc pointer for this window), so
    // transmuting it back to `WNDPROC` is ABI-exact; `CallWindowProcW`/`SendMessageW` run
    // synchronously with integer wparam/lparam (the lparam is packed client coords, not a
    // pointer) and the POINT/RECT out-params are live locals.
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) == 0 {
            return;
        }
        if ScreenToClient(hwnd, &mut pt) == 0 {
            return;
        }
        let mut rc: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut rc) == 0 {
            return;
        }
        if pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom {
            let nudge_x = nudge_client_x(pt.x, rc.left, rc.right);
            let nudge_lparam = pack_client_lparam(nudge_x, pt.y);
            let exact_lparam = pack_client_lparam(pt.x, pt.y);
            let previous = PREVIOUS_WNDPROC.load(Ordering::SeqCst);
            if previous != 0 {
                let previous: WNDPROC = std::mem::transmute(previous);
                if nudge_lparam != exact_lparam {
                    CallWindowProcW(previous, hwnd, WM_MOUSEMOVE, 0, nudge_lparam);
                }
                CallWindowProcW(previous, hwnd, WM_MOUSEMOVE, 0, exact_lparam);
            } else {
                if nudge_lparam != exact_lparam {
                    SendMessageW(hwnd, WM_MOUSEMOVE, 0, nudge_lparam);
                }
                SendMessageW(hwnd, WM_MOUSEMOVE, 0, exact_lparam);
            }
            MAIN_POINTER_GONE.store(false, Ordering::SeqCst);
        }
    }
}

/// `WM_NCCALCSIZE` helper for the borderless main window. The caller answers `wParam` TRUE by
/// returning 0, which gives the window the whole rect as client and removes the one-row
/// non-client strip eframe's undecorated drop shadow leaves at the top (clicks on the window's
/// top edge were swallowed there, and fullscreen kept a dead row where the display's top pixel
/// should be).
///
/// Only a maximized window needs an override: the shell sizes its outer rect by the frame, so
/// the whole-window client would spill past the display; `rgrc[0]` is pinned to the monitor's
/// work area, matching the answer winit gives for that case. A non-maximized window returns
/// early (the caller's `return 0` already gives it the whole window), as does `lparam == 0`.
// SAFETY: `lparam` must be the `NCCALCSIZE_PARAMS*` of a live `WM_NCCALCSIZE` message with
// `wParam` TRUE (the caller checks that); it is writable for the duration of the call and only
// dereferenced synchronously on the UI thread. `hwnd` is the message's window.
unsafe fn cover_window_with_client_area(hwnd: HWND, lparam: LPARAM) {
    use winapi::um::winuser::{
        GetMonitorInfoW, IsZoomed, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONULL,
        NCCALCSIZE_PARAMS,
    };

    if lparam == 0 || IsZoomed(hwnd) == 0 {
        return;
    }

    let params = lparam as *mut NCCALCSIZE_PARAMS;
    let monitor = MonitorFromRect(&(*params).rgrc[0], MONITOR_DEFAULTTONULL);
    if monitor.is_null() {
        return;
    }
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor, &mut info) != 0 {
        (*params).rgrc[0] = info.rcWork;
    }
}

/// Subclass procedure for the main viewer (installed by `install_scale_change_guard`; the
/// original proc is `PREVIOUS_WNDPROC`).
///
/// DPI: Windows answers `WM_DPICHANGED` with a rect that keeps the window's *logical* size, so a
/// window moved to a display of another scale would come out rescaled. Before winit sees the
/// message, `compute_dpi_target` (or `choose_dpi_target` while the floating zoom stage settles)
/// picks the one final rect; `DpiChangeGuard` publishes it so nested `WM_WINDOWPOSCHANGING`
/// placements are forced to it, winit still gets `WM_DPICHANGED` through `CallWindowProcW` so
/// its `ScaleFactorChanged` (`pixels_per_point`) agrees with the geometry, and the rect is
/// re-asserted afterwards if winit skipped its own placement. Only the physical size is
/// preserved (chord anchor, else last settled rect, else the already-rescaled live rect as a
/// last resort); a native-maximized window has no target (the OS owns its rect) and fullscreen
/// uses the destination's fullscreen target. `SCALE_RESTORED` is armed before winit when the
/// target restored the physical size (and after placement when `!restored && !already`), so
/// eframe's synchronous `WM_SIZE` frame consumes it.
///
/// Also owns: `WS_THICKFRAME` filtering (`WM_STYLECHANGING`), native move-loop suppression
/// (`WM_ENTERSIZEMOVE`..`WM_EXITSIZEMOVE`), Win+arrow chords, covered `WM_SYSCOMMAND`
/// maximize/restore, `WM_NCCALCSIZE`, `WM_GETMINMAXINFO`, `WM_PLACE_RECT`/
/// `WM_NATIVE_WINDOW_STATE`/`WM_GHOST_DOWN`, and the post-`WM_MOUSELEAVE` pointer re-sync.
// SAFETY: installed on the main viewer with `SetWindowLongPtrW(GWLP_WNDPROC)` and invoked by
// Windows on the UI thread; `hwnd`/`msg`/`wparam`/`lparam` are the callback's own arguments and
// are forwarded unchanged to the previous proc except where a path deliberately bypasses it.
// `PREVIOUS_WNDPROC` holds the real proc pointer read by `install_scale_change_guard`, so the
// `transmute` back to `WNDPROC` is ABI-exact. Message pointers (`STYLESTRUCT`, `WINDOWPOS`,
// `RECT`) are dereferenced only for the message that carries them and only for the call.
unsafe extern "system" fn scale_change_wndproc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use winapi::um::winuser::{
        CallWindowProcW, GetAsyncKeyState, GetKeyState, ValidateRect, GWL_STYLE, HTCAPTION,
        STYLESTRUCT, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER,
        VK_CONTROL, VK_LBUTTON, VK_MENU, VK_SHIFT, WA_INACTIVE, WINDOWPOS, WM_ACTIVATE,
        WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO,
        WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MOUSELEAVE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCCALCSIZE,
        WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SIZE, WM_STYLECHANGING,
        WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING,
        WM_XBUTTONDOWN,
    };

    let previous = PREVIOUS_WNDPROC.load(Ordering::SeqCst);
    if previous == 0 {
        return def_proc(hwnd, msg, wparam, lparam);
    }
    let previous: WNDPROC = std::mem::transmute(previous);

    // winit rewrites the whole `GWL_STYLE` from its own flags (`set_visible`, minimize/restore,
    // `set_outer_position`, `request_inner_size`, `WM_DPICHANGED`), silently putting the sizing
    // border back on this borderless window — and Aero Snap with it. Filtering `styleNew` keeps
    // `WS_THICKFRAME` off for good while still letting the style change through.
    if msg == WM_STYLECHANGING {
        if wparam == GWL_STYLE as usize && lparam != 0 {
            let ss = &mut *(lparam as *mut STYLESTRUCT);
            let (filtered, removed) = strip_thick_frame_from_style(ss.styleNew);
            if removed {
                ss.styleNew = filtered;
                if crate::diag::enabled() {
                    crate::diag::trace(
                        "drag",
                        &format!(
                            "WM_STYLECHANGING stripped WS_THICKFRAME old=0x{:x} new=0x{:x}",
                            ss.styleOld, filtered
                        ),
                    );
                }
            }
        }
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    if msg == WM_PAINT && crate::diag::enabled() && IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire) {
        note_native_drag(|stats| stats.wm_paint += 1);
    }

    if msg == WM_PAINT
        && should_suppress_paint_during_native_drag(
            IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire),
            NATIVE_MOVE_SAW_SIZE.load(Ordering::Acquire),
        )
    {
        if crate::diag::enabled() {
            note_native_drag(|stats| stats.wm_paint_suppressed += 1);
        }
        // Validate the update region so Windows stops re-posting `WM_PAINT`; the DX12 flip-model
        // swapchain keeps its presented surface independently of the invalid region.
        // SAFETY: `hwnd` is the message's live window; a null `RECT*` validates the whole window
        // without dereferencing a pointer.
        unsafe { ValidateRect(hwnd, std::ptr::null()) };
        return 0;
    }

    if msg == WM_MOUSEMOVE && crate::diag::enabled() && IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire)
    {
        note_native_drag(|stats| stats.wm_mousemove += 1);
    }

    if msg == WM_MOUSELEAVE {
        MAIN_POINTER_GONE.store(true, Ordering::SeqCst);
    } else if msg == WM_MOUSEMOVE {
        if MAIN_POINTER_GONE.swap(false, Ordering::SeqCst) {
            // winit never clears `last_position` on `WM_MOUSELEAVE`. If Windows synthesizes a
            // `WM_MOUSEMOVE` at the exact same client coordinate (e.g., when `zoom_hwnd` hides),
            // winit would deduplicate it and leave `egui-winit`'s `pointer_pos_in_points` as None.
            // Injecting a synchronous 1px nudge first guarantees winit emits `CursorMoved(lparam)`.
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let nudge_x = if x > 0 { x - 1 } else { x + 1 };
            let nudge_lparam = pack_client_lparam(nudge_x, y);
            CallWindowProcW(previous, hwnd, WM_MOUSEMOVE, 0, nudge_lparam);
        }
    } else if matches!(
        msg,
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    ) && MAIN_POINTER_GONE.swap(false, Ordering::SeqCst)
    {
        // Belt-and-suspenders guard: if a click arrives while `MAIN_POINTER_GONE` is set
        // (e.g., after a late `WM_MOUSELEAVE` queued before reveal), synchronously feed a
        // 1px-nudged + exact `WM_MOUSEMOVE` pair first so winit emits `CursorMoved` before
        // `MouseInput` and egui never drops the click.
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let nudge_x = if x > 0 { x - 1 } else { x + 1 };
        let nudge_lparam = pack_client_lparam(nudge_x, y);
        CallWindowProcW(previous, hwnd, WM_MOUSEMOVE, 0, nudge_lparam);
        CallWindowProcW(previous, hwnd, WM_MOUSEMOVE, 0, lparam);
    }

    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (screen_pt, client_pt) = client_lparam_to_screen_point(hwnd, lparam);
            push_main_primary_mouse_event(MainPrimaryMouseEvent::PrimaryDown {
                screen_pt,
                client_pt,
                ctrl: GetKeyState(VK_CONTROL) < 0,
                shift: GetKeyState(VK_SHIFT) < 0,
                alt: GetKeyState(VK_MENU) < 0,
            });
        }
        WM_LBUTTONUP => {
            let (screen_pt, client_pt) = client_lparam_to_screen_point(hwnd, lparam);
            push_main_primary_mouse_event(MainPrimaryMouseEvent::PrimaryUp {
                screen_pt,
                client_pt,
            });
        }
        WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            push_main_primary_mouse_event(MainPrimaryMouseEvent::OtherButtonDown);
        }
        _ => {}
    }

    // The zoom stage owns the wheel while capturing and aborts on focus loss mid-session.
    if msg == WM_MOUSEWHEEL && crate::windows_zoom_stage::try_consume_main_wheel(wparam, lparam) {
        return 0;
    }

    if crate::windows_zoom_stage::is_zoom_session_active()
        && (msg == WM_KILLFOCUS
            || (msg == WM_ACTIVATE && (wparam & 0xFFFF) == WA_INACTIVE as WPARAM))
    {
        crate::windows_zoom_stage::clear_mouse_events();
        crate::windows_zoom_stage::signal_interrupt();
    }

    if msg == WM_PLACE_RECT {
        place_posted_rect(hwnd);
        return 0;
    }

    if msg == WM_NATIVE_WINDOW_STATE {
        place_native_window_state(hwnd);
        return 0;
    }

    // The picture over a resize comes down on a message of its own, not on a frame: the app stops
    // painting once it has nothing new to draw, and an idle viewer would leave it standing until
    // the next mouse move took it down. Only the current generation may take down the cover.
    if msg == WM_GHOST_DOWN {
        handle_safety_ghost_down(hwnd, wparam as u64);
        return 0;
    }

    // Filled with the viewer's background rather than left to the desktop.
    if msg == WM_ERASEBKGND {
        if should_suppress_paint_during_native_drag(
            IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire),
            NATIVE_MOVE_SAW_SIZE.load(Ordering::Acquire),
        ) {
            return 1;
        }
        if erase_window_background(hwnd, wparam as winapi::shared::windef::HDC) {
            return 1;
        }
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    // Windows runs its own modal move/size loop between these two messages: the window is
    // moved by the compositor, not by app frames. Mark it so per-step `Moved` notifications
    // are suppressed and the app's geometry passes stand aside for the duration.
    if msg == WM_ENTERSIZEMOVE {
        NATIVE_MOVE_SAW_SIZE.store(false, Ordering::Release);
        IN_NATIVE_SIZE_MOVE.store(true, Ordering::Release);
        if crate::diag::enabled() {
            *NATIVE_DRAG_STATS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some(NativeDragStats::new(Instant::now()));
        }
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    if msg == WM_NCLBUTTONDOWN && wparam == HTCAPTION as WPARAM {
        if NATIVE_DRAG_ACTIVE.load(Ordering::Acquire)
            && (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) == 0
        {
            // The button came up between the post and this dispatch: never enter the move loop
            // with no button held. Capture was released, so the real release may have gone to
            // another window: hand egui the release itself at the cursor position.
            crate::diag::trace("drag", "cancel early_release");
            NATIVE_DRAG_ACTIVE.store(false, Ordering::Release);
            post_left_button_up_at_cursor(hwnd);
            return 0;
        }
        let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        if NATIVE_DRAG_ACTIVE.swap(false, Ordering::AcqRel) {
            // The modal loop ended without `WM_EXITSIZEMOVE` ever firing.
            crate::diag::trace("drag", "cancel no_exitsizemove");
            NATIVE_MOVE_SAW_SIZE.store(false, Ordering::Release);
            IN_NATIVE_SIZE_MOVE.store(false, Ordering::Release);
            if (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) == 0 {
                post_left_button_up_at_cursor(hwnd);
            }
        }
        return result;
    }

    if msg == WM_EXITSIZEMOVE {
        NATIVE_MOVE_SAW_SIZE.store(false, Ordering::Release);
        IN_NATIVE_SIZE_MOVE.store(false, Ordering::Release);
        if crate::diag::enabled() {
            let stats = NATIVE_DRAG_STATS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(stats) = stats {
                let ms = stats.started.elapsed().as_secs_f64() * 1000.0;
                let wpc = stats.wpc_suppressed + stats.wpc_forwarded;
                let wpc_per_s = if ms > 0.0 {
                    wpc as f64 * 1000.0 / ms
                } else {
                    0.0
                };
                let flags = stats
                    .flags
                    .iter()
                    .map(|entry| {
                        format!(
                            "0x{:x}:{}",
                            entry.flags,
                            if entry.suppressed { 'S' } else { 'F' }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                crate::diag::trace(
                    "drag",
                    &format!(
                        "exit dur_ms={ms:.1} wpc_suppressed={} wpc_forwarded={} wpc_per_s={wpc_per_s:.1} wm_move={} wm_size={} wm_mousemove={} wm_paint={} wm_paint_suppressed={} flags=[{flags}]",
                        stats.wpc_suppressed,
                        stats.wpc_forwarded,
                        stats.wm_move,
                        stats.wm_size,
                        stats.wm_mousemove,
                        stats.wm_paint,
                        stats.wm_paint_suppressed,
                    ),
                );
            }
        }
        if win_key_down() {
            settle_window_rect(hwnd);
        } else {
            record_settled_rect(hwnd);
        }
        let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        if NATIVE_DRAG_ACTIVE.swap(false, Ordering::AcqRel) {
            post_left_button_up_at_cursor(hwnd);
        }
        // Suppressed `WM_WINDOWPOSCHANGED` messages left winit's `outer_rect` at its pre-drag
        // value: deliver one final Moved from the live rectangle so egui, position saving and
        // the display clamp all see where the window actually came to rest.
        if let Some(rect) = window_rect(hwnd) {
            let pos = WINDOWPOS {
                hwnd,
                hwndInsertAfter: std::ptr::null_mut(),
                x: rect.left,
                y: rect.top,
                cx: rect.right - rect.left,
                cy: rect.bottom - rect.top,
                flags: SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW,
            };
            CallWindowProcW(
                previous,
                hwnd,
                WM_WINDOWPOSCHANGED,
                0,
                &pos as *const WINDOWPOS as LPARAM,
            );
        }
        return result;
    }

    // A rectangle written while a Windows key is held is the shell's, from a chord the app never
    // asked for: stamping it is what tells the geometry passes to leave it alone.
    if msg == WM_WINDOWPOSCHANGING || msg == WM_WINDOWPOSCHANGED {
        if win_key_down() {
            note_win_chord();
        }
        if msg == WM_WINDOWPOSCHANGING {
            // Inside a DPI change the handler already computed the one final rect: every nested
            // placement winit makes is forced to it before reaching the window, so no rescaled or
            // nudged rectangle is ever applied and the synchronous frame that follows is sized right.
            if let Some(target) = dpi_target_rect() {
                force_windowpos_rect(lparam, target);
                CHORD_PLACEMENT_REDIRECTED.store(false, Ordering::SeqCst);
                return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
            }
            if refuse_snap_placement(hwnd, lparam) {
                CHORD_PLACEMENT_REDIRECTED.store(false, Ordering::SeqCst);
                return 0;
            }
            let redirected = redirect_chord_placement(hwnd, lparam);
            CHORD_PLACEMENT_REDIRECTED.store(redirected, Ordering::SeqCst);
            return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        }
        if msg == WM_WINDOWPOSCHANGED
            && lparam != 0
            && crate::diag::enabled()
            && IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire)
        {
            let flags = (*(lparam as *const WINDOWPOS)).flags;
            note_native_drag(|stats| {
                stats.record_windowposchanged(
                    flags,
                    should_suppress_moved_during_native_drag(true, flags),
                )
            });
        }
        // During a native move loop, winit turns every position step into `Moved`, which
        // egui-winit 0.37 answers with a repaint request: a full CPU/GPU frame per OS move
        // step. Forwarding straight to the default proc keeps the compositor moving the window
        // alone; winit is told once on `WM_EXITSIZEMOVE`.
        if lparam != 0
            && should_suppress_moved_during_native_drag(
                IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire),
                (*(lparam as *const WINDOWPOS)).flags,
            )
        {
            let result = def_proc(hwnd, msg, wparam, lparam);
            settle_window_rect(hwnd);
            hold_chord_rect(hwnd);
            return result;
        }
        // The last moment before the window is painted: a placement that got past the refusal is
        // written back here, in the same message pass, so its new rectangle is never drawn.
        let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        if !in_dpi_change() {
            settle_window_rect(hwnd);
            hold_chord_rect(hwnd);
            if CHORD_PLACEMENT_REDIRECTED.swap(false, Ordering::SeqCst) {
                record_settled_rect(hwnd);
            }
        }
        return result;
    }

    // The shell carries Win+Shift+arrow itself and then the window never sees the arrow. When it
    // leaves the chord to the window, this is the only place that can honour it. The key-up is
    // covered too: a chord the shell half-consumed is seen as a release and nothing else.
    if matches!(msg, WM_SYSKEYDOWN | WM_KEYDOWN | WM_SYSKEYUP | WM_KEYUP) {
        let key_up = msg == WM_SYSKEYUP || msg == WM_KEYUP;
        // Bit 30 of the key message is set when the key was already down: auto-repeat.
        let repeat = !key_up && (lparam & (1 << 30)) != 0;
        if handle_win_chord_key(hwnd, wparam, key_up, repeat) {
            return 0;
        }
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    // Any other move or resize is the shell's chord or the app's own: while no Windows key is
    // held, the rectangle it lands on is the one the next chord is undone to.
    //
    // The sizing border is not taken off here. A style change forces a frame recalculation, and
    // that discards what the compositor holds for the window: done on the frame that just resized
    // it, the viewer showed the desktop until the next frame was painted. It rides along with a
    // placement instead (`place_posted_rect`), where the rectangle and the recalculation are one
    // step.
    if msg == WM_MOVE || msg == WM_SIZE {
        let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        // The OS-scaled rectangle winit applies inside a DPI change is only the intermediate
        // answer: the DPI handler writes the final rect itself in the same message pass, so it
        // must not be recorded as settled or covered with a GDI fill first.
        if in_dpi_change() {
            return result;
        }
        if msg == WM_MOVE && IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire) {
            if crate::diag::enabled() {
                note_native_drag(|stats| stats.wm_move += 1);
            }
            // Recorded once on `WM_EXITSIZEMOVE`: writing the settled rectangle on every step of
            // the OS move loop would take the mutex per pixel for a rectangle that is not final.
            return result;
        }
        if msg == WM_SIZE && IN_NATIVE_SIZE_MOVE.load(Ordering::Acquire) {
            // Any real size change inside the move loop resumes normal `WM_PAINT` forwarding.
            NATIVE_MOVE_SAW_SIZE.store(true, Ordering::Release);
            if crate::diag::enabled() {
                note_native_drag(|stats| stats.wm_size += 1);
            }
        }
        if msg == WM_SIZE {
            let width = (lparam & 0xFFFF) as i32;
            let height = ((lparam >> 16) & 0xFFFF) as i32;
            if size_change_crosses_a_display(hwnd, width, height) {
                // Growing into or shrinking off a display leaves an area with nothing drawn in
                // it: with no background brush the compositor shows the desktop there until the
                // next frame is swapped. Filled here, inside the placement that resized it, so
                // that moment never reaches the screen. A resize inside the window's own area
                // keeps its content, and painting it would only blink.
                paint_window_background_now(hwnd);
            }
        }
        if win_key_down() {
            settle_window_rect(hwnd);
        } else {
            record_settled_rect(hwnd);
        }
        return result;
    }

    // An OS maximize/restore runs behind an opaque solid cover and a cloak, so the native resize
    // is never seen mid-frame with stale surface contents. Minimize and restore-from-minimized
    // are left completely to the shell (they do not flash); Win+Up is refused as a chord.
    if msg == WM_SYSCOMMAND {
        let zoomed = is_window_maximized(hwnd);
        // SAFETY: `IsIconic` is a handle-only query; `hwnd` is the message's window and a dead
        // handle returns 0 (not iconic).
        let iconic = unsafe { winapi::um::winuser::IsIconic(hwnd) } != 0;
        let action = classify_syscommand(
            wparam,
            zoomed,
            iconic,
            win_key_down(),
            COVERED_CALL_ACTIVE.load(Ordering::SeqCst),
        );
        match action {
            NativeSysCommand::Pass => {
                return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
            }
            NativeSysCommand::RefuseMaximize => {
                crate::diag::trace("chord", "refused the chord's maximise");
                return 0;
            }
            NativeSysCommand::CoveredMaximize | NativeSysCommand::CoveredRestore => {
                let maximize = matches!(action, NativeSysCommand::CoveredMaximize);
                let target = if maximize {
                    native_maximize_cover_target(hwnd)
                } else {
                    native_restore_cover_target(hwnd)
                };
                if let Some(target) = target {
                    if begin_solid_covered_transition(hwnd, target) {
                        let result = {
                            let _covered = CoveredCallGuard::enter();
                            let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
                            if !maximize {
                                let matches = window_rect(hwnd)
                                    .is_some_and(|rect| rect_matches_within(rect, target, 2));
                                if !matches {
                                    set_window_rect(
                                        hwnd,
                                        target.left,
                                        target.top,
                                        target.width(),
                                        target.height(),
                                    );
                                }
                            }
                            result
                        };
                        mark_covered_transition_placed();
                        wake_for_covered_transition(hwnd);
                        return result;
                    }
                }
                return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
            }
        }
    }

    if msg == WM_SETTINGCHANGE {
        // winit answers `WM_SETTINGCHANGE` by calling `try_theme` with its stored per-window
        // preference, which is always `None` (`WindowState::new` is the only writer of
        // `preferred_theme`; `Window::set_theme` does not record it), so the window is re-themed
        // to the OS theme behind the app's back — on a light app with Windows dark, the caption
        // bar went black with nothing telling egui. Flagging the frame-theme record dirty makes
        // the app loop resync its own theme on the next frame; event-driven, no polling.
        note_frame_theme_may_have_changed();
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    if msg == WM_NCCALCSIZE {
        if wparam == 0 {
            return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        }
        cover_window_with_client_area(hwnd, lparam);
        return 0;
    }

    if msg == WM_GETMINMAXINFO {
        let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);
        // A maximized window the shell is carrying to another display must be allowed to
        // maximize on that display. Pinning the answer to the display holding the window's old
        // centre is what refused the move.
        if !win_key_down() {
            override_maximize_target(hwnd, lparam);
        }
        return result;
    }

    if msg != WM_DPICHANGED {
        return CallWindowProcW(previous, hwnd, msg, wparam, lparam);
    }

    // The OS's suggested rect is placed on the destination display, so its monitor says where
    // the window landed; snapshot it before winit rewrites the rectangle.
    let suggested = if lparam != 0 {
        Some(*(lparam as *const RECT))
    } else {
        None
    };
    let live = window_rect(hwnd);

    // Compute the one final rectangle before winit sees the message. The shell has usually
    // already rescaled the live rect to the destination DPI by now, so the preserved size comes
    // from the chord anchor or the last settled rectangle, never from the live one unless both
    // are unknown. Winit reads this through `WM_WINDOWPOSCHANGING` and its own `SetWindowPos`
    // applies the final rect in one shot instead of 2x/4x with a monitor nudge.
    let zoom_session_active = crate::windows_zoom_stage::is_zoom_session_active();
    let target = choose_dpi_target(zoom_session_active, zoom_settle_target_rect(), || {
        compute_dpi_target(hwnd, suggested, live)
    });
    if let Some(target) = target {
        arm_transition_cloak(hwnd, target.rect);
    }

    // Hold the geometry guard across the whole message, including the nested move/resize
    // messages winit's and this handler's own `SetWindowPos` generate: the final rect is written
    // here, so the nested passes must neither adopt nor revert the OS-scaled one.
    let _dpi_change_guard = DpiChangeGuard::enter(target.map(|target| target.rect));

    // Arm the scale-restore flag before winit runs: the synchronous `WM_SIZE` frame eframe paints
    // inside `CallWindowProcW` is the one that must consume it (and halve the point zoom), or the
    // flag is left stale for the next scale change.
    if target.is_some_and(|target| target.restored) {
        SCALE_RESTORED.store(true, Ordering::SeqCst);
    }

    let result = CallWindowProcW(previous, hwnd, msg, wparam, lparam);

    // The shell asks for larger icons on the display the window moved to; the handles loaded at
    // the previous scale would be rescaled from there.
    install_app_icons(hwnd);

    if let Some(target) = target {
        let already = window_rect(hwnd).is_some_and(|now| rect_matches_within(now, target.rect, 0));
        // Winit normally applied the forced rect through `WM_WINDOWPOSCHANGING`; if it skipped
        // its own `SetWindowPos` (scale unchanged, refused placement) the same rect is written
        // here. A native-maximized window never has a target, so it is never rewritten.
        let placed = already || {
            if !target.fullscreen {
                RESTORE_IN_FLIGHT.store(true, Ordering::SeqCst);
            }
            let placed = {
                let _restore = RestoreWriteGuard::enter();
                set_window_rect(
                    hwnd,
                    target.rect.left,
                    target.rect.top,
                    target.rect.width(),
                    target.rect.height(),
                )
            };
            if !target.fullscreen {
                RESTORE_IN_FLIGHT.store(false, Ordering::SeqCst);
            }
            placed
        };
        crate::diag::trace(
            "rect",
            &format!(
                "dpi target=({},{},{},{}) fullscreen={} restored={} already={already} placed={placed}",
                target.rect.left,
                target.rect.top,
                target.rect.right,
                target.rect.bottom,
                target.fullscreen,
                target.restored,
            ),
        );
        if placed {
            if !target.restored && !already {
                SCALE_RESTORED.store(true, Ordering::SeqCst);
            }
            record_settled_rect(hwnd);
        }
    }

    result
}

/// `DefWindowProcW` for messages that must bypass the subclassed winit proc.
// SAFETY: forwards the message's own `hwnd`/`wparam`/`lparam` untouched to `DefWindowProcW`;
// no pointers are dereferenced here, and a stale handle just returns 0.
unsafe fn def_proc(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use winapi::um::winuser::DefWindowProcW;

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Rewrites only the maximize fields of a `WM_GETMINMAXINFO` answer; a no-op while
/// `FULLSCREEN_TARGET` is set or `lparam == 0`.
///
/// The default answer for an undecorated window inflates `rcWork` by `SM_CXSIZEFRAME +
/// SM_CXPADDEDBORDER` and reuses geometry computed for a previous display, so the maximized
/// window overshoots the work area edges. Writing the display's own rectangles over it makes
/// maximize cover `rcWork` exactly. The track sizes stay as the previous proc computed them.
// SAFETY: `lparam` must be the live `MINMAXINFO*` of a `WM_GETMINMAXINFO` message on the UI
// thread (0 returns early); the struct is only written for the duration of this call.
unsafe fn override_maximize_target(hwnd: HWND, lparam: LPARAM) {
    use winapi::um::winuser::MINMAXINFO;

    if FULLSCREEN_TARGET.load(Ordering::SeqCst) || lparam == 0 {
        return;
    }
    let Some(rect) = window_rect(hwnd) else {
        return;
    };
    let centre = (
        rect.left + (rect.right - rect.left) / 2,
        rect.top + (rect.bottom - rect.top) / 2,
    );
    let Some(display) = monitor_info_at(centre.0, centre.1) else {
        return;
    };
    let monitor = crate::window_geometry::Rect::new(
        display.monitor.left,
        display.monitor.top,
        display.monitor.right,
        display.monitor.bottom,
    );
    let work = crate::window_geometry::Rect::new(
        display.work.left,
        display.work.top,
        display.work.right,
        display.work.bottom,
    );
    let (x, y, width, height) = crate::window_geometry::maximize_target(monitor, work);

    let info = lparam as *mut MINMAXINFO;
    (*info).ptMaxPosition.x = x;
    (*info).ptMaxPosition.y = y;
    (*info).ptMaxSize.x = width;
    (*info).ptMaxSize.y = height;
}

// ── Win+arrow suppression ──────────────────────────────────────────────────────

/// `SetWindowsHookExW(WH_KEYBOARD_LL)` handle installed on the UI thread; never unhooked
/// (process exit removes it). The hook proc only runs while that thread pumps messages.
static SWALLOW_HOOK: AtomicIsize = AtomicIsize::new(0);

/// Physical numpad key state, one bit per `NumpadKey`: `DOWN` is the live mask, `PRESSED`/
/// `RELEASED` accumulate edges for `take_numpad_input_state`. egui merges numpad keys into their
/// main-keyboard counterparts, so the shortcut layer reads these to tell them apart.
static NUMPAD_DOWN: AtomicU32 = AtomicU32::new(0);
static NUMPAD_PRESSED: AtomicU32 = AtomicU32::new(0);
static NUMPAD_RELEASED: AtomicU32 = AtomicU32::new(0);

/// PS/2 set-1 scan code + extended flag -> physical numpad key.
fn numpad_key_from_scan(scan: u32, extended: bool) -> Option<crate::config::NumpadKey> {
    use crate::config::NumpadKey;

    Some(match (scan, extended) {
        (0x52, false) => NumpadKey::Num0,
        (0x4F, false) => NumpadKey::Num1,
        (0x50, false) => NumpadKey::Num2,
        (0x51, false) => NumpadKey::Num3,
        (0x4B, false) => NumpadKey::Num4,
        (0x4C, false) => NumpadKey::Num5,
        (0x4D, false) => NumpadKey::Num6,
        (0x47, false) => NumpadKey::Num7,
        (0x48, false) => NumpadKey::Num8,
        (0x49, false) => NumpadKey::Num9,
        (0x4E, false) => NumpadKey::Add,
        (0x4A, false) => NumpadKey::Subtract,
        (0x37, false) => NumpadKey::Multiply,
        (0x35, true) => NumpadKey::Divide,
        (0x53, false) => NumpadKey::Decimal,
        (0x7E, false) => NumpadKey::Comma,
        (0x59, false) => NumpadKey::Equal,
        (0x1C, true) => NumpadKey::Enter,
        _ => return None,
    })
}

fn record_numpad_transition(scan: u32, extended: bool, down: bool) {
    let Some(key) = numpad_key_from_scan(scan, extended) else {
        return;
    };
    let bit = key.bit_mask();
    if down {
        let was_down = NUMPAD_DOWN.fetch_or(bit, Ordering::SeqCst);
        if was_down & bit == 0 && app_window_focused() {
            NUMPAD_PRESSED.fetch_or(bit, Ordering::SeqCst);
        }
    } else {
        let was_down = NUMPAD_DOWN.fetch_and(!bit, Ordering::SeqCst);
        if was_down & bit != 0 && app_window_focused() {
            NUMPAD_RELEASED.fetch_or(bit, Ordering::SeqCst);
        }
    }
}

/// Snapshot and clear this frame's physical numpad edges. Only reports state
/// while one of this app's windows owns the foreground, so numpad keys pressed
/// in another app can never trigger or capture here.
pub fn take_numpad_input_state() -> crate::app::NumpadInputState {
    if !app_window_focused() {
        NUMPAD_PRESSED.store(0, Ordering::SeqCst);
        NUMPAD_RELEASED.store(0, Ordering::SeqCst);
        return crate::app::NumpadInputState::default();
    }
    crate::app::NumpadInputState {
        pressed: NUMPAD_PRESSED.swap(0, Ordering::SeqCst),
        released: NUMPAD_RELEASED.swap(0, Ordering::SeqCst),
        down: NUMPAD_DOWN.load(Ordering::SeqCst),
    }
}

/// Set while the chord guard is writing the rectangle itself, so its own writes are not refused.
static RESTORE_WRITE: AtomicBool = AtomicBool::new(false);

/// Whether the last `WM_WINDOWPOSCHANGING` rewrote a chord placement, so the `WM_WINDOWPOSCHANGED`
/// that follows records the landed rectangle as settled.
static CHORD_PLACEMENT_REDIRECTED: AtomicBool = AtomicBool::new(false);

/// Holds `RESTORE_WRITE` for one placement of the guard's own, restoring the previous value so
/// a nested placement cannot clear an outer guard's exemption early.
struct RestoreWriteGuard {
    was_active: bool,
}

impl RestoreWriteGuard {
    fn enter() -> Self {
        Self {
            was_active: RESTORE_WRITE.swap(true, Ordering::SeqCst),
        }
    }
}

impl Drop for RestoreWriteGuard {
    fn drop(&mut self) {
        RESTORE_WRITE.store(self.was_active, Ordering::SeqCst);
    }
}

/// Whether the window was maximised when the current chord began.
static ANCHOR_ZOOMED: AtomicBool = AtomicBool::new(false);

/// One flag per swallowed arrow, indexed by `swallow_slot` (0 Left, 1 Right, 2 Up): true once
/// the press was swallowed, so the matching release is swallowed too.
static SWALLOWED_DOWN: [AtomicBool; 3] = [
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
];

const MOD_WIN_LEFT: u32 = 1 << 0;
const MOD_WIN_RIGHT: u32 = 1 << 1;
const MOD_SHIFT_LEFT: u32 = 1 << 2;
const MOD_SHIFT_RIGHT: u32 = 1 << 3;

/// The modifiers as the hook itself sees them.
///
/// `GetAsyncKeyState` is not dependable inside a low-level hook: it is read while the event is
/// still being routed, so a chord's modifier can read as up although its press came through a
/// moment before. Tracking the modifier presses in the hook keeps the answer to what actually
/// arrived, and the state is seeded from the machine once so a key already held at install works.
static MODIFIERS: AtomicU32 = AtomicU32::new(0);

fn modifier_bit(vk: u32) -> Option<u32> {
    use winapi::um::winuser::{VK_LSHIFT, VK_LWIN, VK_RSHIFT, VK_RWIN, VK_SHIFT};

    match vk as i32 {
        v if v == VK_LWIN as i32 => Some(MOD_WIN_LEFT),
        v if v == VK_RWIN as i32 => Some(MOD_WIN_RIGHT),
        v if v == VK_LSHIFT as i32 => Some(MOD_SHIFT_LEFT),
        v if v == VK_RSHIFT as i32 => Some(MOD_SHIFT_RIGHT),
        // Input that names only the generic key is taken as either side.
        v if v == VK_SHIFT as i32 => Some(MOD_SHIFT_LEFT | MOD_SHIFT_RIGHT),
        _ => None,
    }
}

/// Reads the modifiers once, for a chord that was already being held when the hook went in.
fn seed_modifiers() {
    use winapi::um::winuser::{GetAsyncKeyState, VK_LWIN, VK_RWIN, VK_SHIFT};

    let mut bits = 0;
    // SAFETY: three argument-only global key-state queries (no handles or pointers); bit 15
    // (`0x8000`) is each key's physical down state.
    unsafe {
        if (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0 {
            bits |= MOD_WIN_LEFT;
        }
        if (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0 {
            bits |= MOD_WIN_RIGHT;
        }
        if (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 {
            bits |= MOD_SHIFT_LEFT | MOD_SHIFT_RIGHT;
        }
    }
    MODIFIERS.store(bits, Ordering::SeqCst);
}

fn swallow_slot(vk: u32) -> Option<usize> {
    use winapi::um::winuser::{VK_LEFT, VK_RIGHT, VK_UP};

    match vk as i32 {
        v if v == VK_LEFT as i32 => Some(0),
        v if v == VK_RIGHT as i32 => Some(1),
        v if v == VK_UP as i32 => Some(2),
        _ => None,
    }
}

/// Is the foreground window one of this process's windows?
///
/// Settings, the stash and the dialogs are viewports of the same process, so this covers every
/// window the app owns — and nothing else: chords stay the shell's while another app is focused.
fn app_window_focused() -> bool {
    focused_app_window().is_some()
}

/// The app's own window that has the foreground, if one does: the viewer, the stash or settings.
fn focused_app_window() -> Option<HWND> {
    use winapi::um::processthreadsapi::GetCurrentProcessId;
    use winapi::um::winuser::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: `GetForegroundWindow` is an argument-free query; `pid` is a live local written by
    // `GetWindowThreadProcessId` (which also accepts a stale handle, leaving `pid` 0).
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(foreground, &mut pid);
        (pid != 0 && pid == GetCurrentProcessId()).then_some(foreground)
    }
}

/// Takes the compositor's frame off a borderless window.
///
/// Windows 11 still draws a 1 px system-colour border over the outermost pixel and rounds the
/// corners while the caption styles winit needs for maximize are set; the app draws its own
/// chrome, so both are turned off. Older Windows rejects the attributes, leaving the window as
/// it was.
pub fn remove_dwm_window_frame(hwnd: HWND) {
    use winapi::um::dwmapi::DwmSetWindowAttribute;

    if hwnd.is_null() {
        return;
    }

    // DWMWA_WINDOW_CORNER_PREFERENCE and DWMWA_BORDER_COLOR are newer than the winapi crate's
    // table; DWMWCP_DONOTROUND and DWMWA_COLOR_NONE ("no border") come from the same headers.
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    let attribute_size = std::mem::size_of::<u32>() as u32;

    // SAFETY: `hwnd` was null-checked above; each value is a live stack `u32` whose size matches
    // `attribute_size`, and unsupported attributes just return an error (ignored).
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &DWMWCP_DONOTROUND as *const u32 as *const _,
            attribute_size,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &DWMWA_COLOR_NONE as *const u32 as *const _,
            attribute_size,
        );
    }
}

/// Takes the snap transition away from a window: the shell keeps animating a chord the app is
/// about to undo, and an animation of a move that is being reverted is the whole artefact.
pub fn disable_window_transitions(hwnd: HWND) {
    use winapi::shared::minwindef::BOOL;
    use winapi::um::dwmapi::DwmSetWindowAttribute;

    if hwnd.is_null() {
        return;
    }
    // DWMWA_TRANSITIONS_FORCEDISABLED, which the winapi crate does not name.
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    let disabled: BOOL = 1;
    // SAFETY: `hwnd` was null-checked above; `disabled` is a live stack `BOOL` of exactly the
    // size passed. Failure (older DWM) is only traced.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disabled as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        )
    };
    crate::diag::trace("chord", &format!("transitions hr=0x{result:x}"));
}

/// Swallows Win+Left, Win+Right and Win+Up for the app's windows in every mode.
///
/// Win+Down (minimize) and Win+Shift+Left/Right (carry to the neighbour display) are left alone:
/// the chord is passed to the next hook and the shell handles it as before. The press is consumed
/// before the shell sees it, so the window is no longer snapped, maximized or moved by these
/// chords. The release is consumed when the press was swallowed, or while the same chord is
/// still held in a focused app window (the press may predate the focus).
// SAFETY: `WH_KEYBOARD_LL` hook proc run by Windows on the installing (UI) thread for every
// thread's input; `lparam` is a live `KBDLLHOOKSTRUCT*` only when `code >= 0` (checked below) and
// is read without outliving the call. Every non-swallowed path chains to `CallNextHookEx`.
unsafe extern "system" fn win_arrow_swallow_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use winapi::um::winuser::{
        CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    if code >= 0 && lparam != 0 {
        let event = lparam as *const KBDLLHOOKSTRUCT;
        let vk = (*event).vkCode;
        let message = wparam as u32;
        let key_up = message == WM_KEYUP || message == WM_SYSKEYUP;
        let key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;

        if key_down || key_up {
            // LLKHF_EXTENDED (0x01) distinguishes numpad Enter/Divide from
            // the main-keyboard keys on the same scan code.
            record_numpad_transition((*event).scanCode, (*event).flags & 0x01 != 0, key_down);
        }

        if let Some(bit) = modifier_bit(vk) {
            if key_down {
                MODIFIERS.fetch_or(bit, Ordering::SeqCst);
            } else if key_up {
                MODIFIERS.fetch_and(!bit, Ordering::SeqCst);
            }
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        if let Some(slot) = swallow_slot(vk) {
            let modifiers = MODIFIERS.load(Ordering::SeqCst);
            // The machine is consulted as well: Win chords are handled deep enough in the shell
            // that the Windows key press itself need not reach a low-level hook, and a chord's
            // modifier must not depend on that press having been delivered here.
            let win_held = modifiers & (MOD_WIN_LEFT | MOD_WIN_RIGHT) != 0 || win_key_down();
            let shift_held =
                modifiers & (MOD_SHIFT_LEFT | MOD_SHIFT_RIGHT) != 0 || shift_key_down();
            let focused = app_window_focused();
            let chord = win_held && !shift_held && focused;
            if key_down && chord {
                crate::diag::trace("chord", &format!("swallowed arrow vk={vk}"));
                SWALLOWED_DOWN[slot].store(true, Ordering::SeqCst);
                return 1;
            }
            if key_up {
                let taken = SWALLOWED_DOWN[slot].swap(false, Ordering::SeqCst);
                if taken || chord {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// Installs the keyboard hook once, on the UI thread that owns the window and its message pump.
///
/// A `WH_KEYBOARD_LL` proc is only called while the thread that installed it pumps messages;
/// winit's loop runs only on the UI thread. `STARTED` is marked before the call, so a failed
/// install is permanent and never retried.
pub fn install_win_arrow_swallow() {
    use winapi::um::winuser::{SetWindowsHookExW, WH_KEYBOARD_LL};

    static STARTED: OnceLock<()> = OnceLock::new();

    if STARTED.set(()).is_err() {
        return;
    }
    // SAFETY: `WH_KEYBOARD_LL` needs a null module handle and thread id 0 hooks all threads; the
    // proc lives in this module. The returned handle is stored for the process lifetime and never
    // unhooked (process exit removes it).
    unsafe {
        let hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(win_arrow_swallow_hook),
            std::ptr::null_mut(),
            0,
        );
        if hook.is_null() {
            crate::diag::trace(
                "chord",
                &format!(
                    "keyboard swallow hook failed to install err={}",
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
                ),
            );
            return;
        }
        SWALLOW_HOOK.store(hook as isize, Ordering::SeqCst);
        seed_modifiers();
        crate::diag::trace("chord", "keyboard swallow hook installed");
    }
}

/// Whether the move the shell is about to make is a Win+Left/Right/Up snap, which is refused in
/// place so the window never leaves its rectangle and nothing is left to animate.
///
/// The chord's own carry (Win+Shift) is not a snap, minimising for Win+Down is left alone, and
/// the restore this app writes is exempt so it can undo whatever did get through.
// SAFETY: `lparam` is the `WINDOWPOS*` of the live `WM_WINDOWPOSCHANGING` message being handled
// (0 returns early) and is only read synchronously on the UI thread; `hwnd` is that message's
// window.
unsafe fn refuse_snap_placement(hwnd: HWND, lparam: LPARAM) -> bool {
    use winapi::um::winuser::{IsIconic, SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS};

    if win_key_down() {
        // winit can have written the sizing border back since the timer last looked.
        strip_thick_frame(hwnd);
    }
    if lparam == 0 || RESTORE_WRITE.load(Ordering::SeqCst) {
        return false;
    }
    if !win_key_down() || shift_key_down() || IsIconic(hwnd) != 0 {
        return false;
    }
    let proposed = &*(lparam as *const WINDOWPOS);
    // The iconic place Win+Down moves the window to, and anything that leaves it where it is.
    if proposed.x <= -32000 || proposed.y <= -32000 {
        return false;
    }
    if proposed.flags & SWP_NOSIZE != 0 && proposed.flags & SWP_NOMOVE != 0 {
        return false;
    }
    crate::diag::trace("chord", "refused the chord's placement");
    true
}

/// Removes `WS_THICKFRAME` (the sizing border Aero Snap needs) from a style and reports whether
/// it was present; the `WM_STYLECHANGING` filter in `scale_change_wndproc` calls this whenever
/// winit rewrites `GWL_STYLE` from its own flags.
#[inline]
fn strip_thick_frame_from_style(style: u32) -> (u32, bool) {
    use winapi::um::winuser::WS_THICKFRAME;

    (style & !WS_THICKFRAME, (style & WS_THICKFRAME) != 0)
}

/// Takes the sizing border off: Aero Snap divides the screen with it, and the snap's resize is what
/// the window is seen doing before it is put back.
///
/// The `SWP_FRAMECHANGED` recalculation discards composited content, so it only runs behind a
/// placement's opaque cover (`place_posted_rect`), at install, or as the rare chord/drag safety
/// net (`refuse_snap_placement`, `start_native_window_drag`) — never after a resize.
pub fn strip_thick_frame(hwnd: HWND) {
    use winapi::um::winuser::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_THICKFRAME,
    };

    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` was null-checked above; the style get/set calls take a handle plus an
    // integer index/value, `SetWindowPos` gets integer coordinates/flags and a null
    // `hwndInsertAfter`, and a stale handle fails harmless.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style & WS_THICKFRAME as isize == 0 {
            return;
        }
        fs_trace("style", || {
            format!(
                "stripping WS_THICKFRAME rect={:?}",
                window_rect(hwnd).map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)),
            )
        });
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_THICKFRAME as isize));
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Per window, the last no-Windows-key rect `(left, top, width, height)` a chord is undone to.
static SETTLED_RECTS: std::sync::Mutex<
    Option<std::collections::HashMap<isize, (i32, i32, i32, i32)>>,
> = std::sync::Mutex::new(None);

/// Records the rectangle a window rests on while no chord is being pressed; iconic windows are
/// skipped (their rect is the shell's -32000 parking spot).
pub fn record_settled_rect(hwnd: HWND) {
    let Some(rect) = window_rect(hwnd) else {
        return;
    };
    // SAFETY: `IsIconic` is a handle-only query; a null/dead handle returns 0.
    if unsafe { winapi::um::winuser::IsIconic(hwnd) } != 0 {
        return;
    }
    let mut settled = SETTLED_RECTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    settled
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(
            hwnd as isize,
            (
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            ),
        );
}

/// The rectangle last recorded for `hwnd` as settled, if any.
fn settled_rect_for(hwnd: HWND) -> Option<crate::window_geometry::Rect> {
    let settled = SETTLED_RECTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let &(left, top, width, height) = settled.as_ref()?.get(&(hwnd as isize))?;
    (width > 0 && height > 0)
        .then(|| crate::window_geometry::Rect::new(left, top, left + width, top + height))
}

/// The display a rectangle belongs to, by the display under its centre.
fn rect_display(rect: RECT) -> Option<crate::window_geometry::Rect> {
    let center_x = (rect.left + rect.right) / 2;
    let center_y = (rect.top + rect.bottom) / 2;
    monitor_rects().into_iter().find(|display| {
        center_x >= display.left
            && center_x < display.right
            && center_y >= display.top
            && center_y < display.bottom
    })
}

/// Keeps the window on the rectangle it rested on while a Windows key is held.
///
/// A snap hands the window a new rectangle before the window procedure can always refuse it, so
/// the settled rectangle is written back as soon as the shell changes it — in the same message
/// pass, before the window can be painted there. `Win`+`Down` is left minimised, and
/// `Win`+`Shift`+`Left`/`Right` adopts the rectangle it lands on: that move is the chord's point.
// SAFETY: `hwnd` must be a live window handle on the UI thread (wndproc callers pass the
// message's window); it only reaches `IsIconic`, `window_rect` and `set_window_rect`, which fail
// safe on a stale handle.
unsafe fn settle_window_rect(hwnd: HWND) {
    use winapi::um::winuser::IsIconic;

    if in_dpi_change()
        || RESTORE_WRITE.load(Ordering::SeqCst)
        || !win_key_down()
        || IsIconic(hwnd) != 0
    {
        return;
    }
    let Some(rect) = window_rect(hwnd) else {
        return;
    };
    let current = (
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    );
    let mut all = SETTLED_RECTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let settled = all.get_or_insert_with(std::collections::HashMap::new);
    let Some((left, top, width, height)) = settled.get(&(hwnd as isize)).copied() else {
        return;
    };
    if (left, top, width, height) == current {
        return;
    }
    let held = RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    // A move that lands on another display is the chord's carry, not a snap: keep that rectangle.
    if rect_display(rect) != rect_display(held) {
        settled.insert(hwnd as isize, current);
        return;
    }
    drop(all);
    crate::diag::trace("chord", "wrote the settled rectangle back before the paint");
    RESTORE_WRITE.store(true, Ordering::SeqCst);
    set_window_rect(hwnd, left, top, width, height);
    RESTORE_WRITE.store(false, Ordering::SeqCst);
}

/// Puts a window back on the rectangle its chord started from, in the same message pass as the
/// move that took it away, so the moved rectangle is never painted.
// SAFETY: `hwnd` must be a live window handle on the UI thread (wndproc callers pass the
// message's window); every helper it calls is handle-safe and writes are guarded by
// `RESTORE_WRITE`.
unsafe fn hold_chord_rect(hwnd: HWND) {
    if in_dpi_change()
        || RESTORE_WRITE.load(Ordering::SeqCst)
        || !win_key_down()
        || shift_key_down()
    {
        return;
    }
    let Some(anchor) = chord_anchor() else {
        return;
    };
    // A maximise is undone by its state, and its rectangle is the maximised one.
    if is_window_maximized(hwnd) != anchor_is_zoomed() {
        return;
    }
    let Some(now) = window_rect(hwnd) else {
        return;
    };
    let anchor_rect = winapi_rect_from(anchor);
    // A chord that landed on another display is the carry's point, not a move to undo: adopt the
    // landed rectangle and re-anchor there so the next chord starts from the display it is on.
    if rect_display(now) != rect_display(anchor_rect) {
        crate::diag::trace(
            "chord",
            &format!(
                "adopted the cross-display chord rect ({},{}) {}x{}",
                now.left,
                now.top,
                now.right - now.left,
                now.bottom - now.top
            ),
        );
        let landed = rect_from_winapi(now);
        record_settled_rect(hwnd);
        set_chord_anchor(Some(landed));
        return;
    }
    let width = anchor.right - anchor.left;
    let height = anchor.bottom - anchor.top;
    let moved = (now.left - anchor.left).abs() > 2
        || (now.top - anchor.top).abs() > 2
        || (now.right - now.left - width).abs() > 2
        || (now.bottom - now.top - height).abs() > 2;
    if moved {
        crate::diag::trace("chord", "wrote the chord's rectangle back before the paint");
        RESTORE_WRITE.store(true, Ordering::SeqCst);
        set_window_rect(hwnd, anchor.left, anchor.top, width, height);
        RESTORE_WRITE.store(false, Ordering::SeqCst);
    }
}

/// Whether the window was maximised when its chord began, as the watcher last recorded it.
fn anchor_is_zoomed() -> bool {
    ANCHOR_ZOOMED.load(Ordering::SeqCst)
}

/// The identity the shell files this process's taskbar buttons under.
///
/// `packaging/nsis/installer.nsi` stamps the same id onto the shortcuts it creates
/// (`ApplicationID::Set`), so a viewer started from the Start Menu and one started by opening a
/// file land on one taskbar button instead of two.
pub const APP_USER_MODEL_ID: &str = "dev.rust-image-viewer.app";

/// Tells the shell which taskbar identity this process belongs to.
pub fn claim_taskbar_identity() {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let id = HSTRING::from(APP_USER_MODEL_ID);
    // SAFETY: `id` is a live `HSTRING` for the duration of the call; the API only reads it.
    match unsafe { SetCurrentProcessExplicitAppUserModelID(&id) } {
        Ok(()) => {
            crate::diag::trace("icon", "claimed the taskbar identity");
        }
        Err(error) => {
            crate::diag::trace("icon", &format!("taskbar identity refused: {error}"));
        }
    }
}

/// Puts the executable's own icon resource on the window, at the sizes the shell asks for, and
/// on its window class.
///
/// eframe's `AppTitleIconSetter` sets `ICON_BIG`/`ICON_SMALL` once on the active window from
/// `build_app_icon()`'s single 256 px RGBA image scaled to system-DPI `GetSystemMetrics` — a
/// high-DPI display gets an upscaled frame, other windows none, DPI changes are not followed.
/// `build.rs` embeds `assets/icon.ico` (resource id 1, 16..256 px frames); loading a frame at
/// `GetSystemMetricsForDpi(GetDpiForWindow(hwnd))` sizes gives each surface its own; class icons
/// (`GCLP_HICON`/`GCLP_HICONSM`) cover other windows, and `WM_DPICHANGED` re-applies it all.
pub fn install_app_icons(hwnd: HWND) {
    use winapi::um::libloaderapi::GetModuleHandleW;
    use winapi::um::winnt::LPCWSTR;
    use winapi::um::winuser::{
        GetDpiForWindow, GetSystemMetricsForDpi, LoadImageW, SendMessageW, SetClassLongPtrW,
        GCLP_HICON, GCLP_HICONSM, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
        MAKEINTRESOURCEW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };

    // The resource id `build.rs` embeds the application icon as.
    const APP_ICON_RESOURCE: u16 = 1;

    if hwnd.is_null() {
        return;
    }

    // SAFETY: `hwnd` was null-checked above; `GetModuleHandleW(null)` queries this module,
    // `MAKEINTRESOURCEW` is an integer resource id (not a dereferenced pointer), `GetDpiForWindow`/
    // `GetSystemMetricsForDpi` take only a handle/index, and `LoadImageW`/`SendMessageW`/
    // `SetClassLongPtrW` take a live handle plus integer icon handles; null loads are skipped.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if module.is_null() {
            return;
        }
        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96,
            dpi => dpi,
        };
        let name = MAKEINTRESOURCEW(APP_ICON_RESOURCE) as LPCWSTR;
        // `LR_SHARED` keeps the handles with the module, so re-loading them for every scale a
        // window is dragged across neither leaks nor takes ownership of what the class holds.
        let load = |metric: i32, metric_y: i32| {
            let (cx, cy) = (
                GetSystemMetricsForDpi(metric, dpi),
                GetSystemMetricsForDpi(metric_y, dpi),
            );
            LoadImageW(
                module,
                name,
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR | LR_SHARED,
            )
        };

        for (kind, metric, metric_y) in [
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            (ICON_BIG, SM_CXICON, SM_CYICON),
        ] {
            let icon = load(metric, metric_y);
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
            }
        }

        // The class icons every other window of this process is created with.
        let small = load(SM_CXSMICON, SM_CYSMICON);
        if !small.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICONSM, small as isize);
        }
        let big = load(SM_CXICON, SM_CYICON);
        if !big.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICON, big as isize);
        }
    }
}

/// Subclasses the viewer window proc (the scale guard) and installs icons, the frameless DWM
/// frame, border/snap stripping, the chord and fullscreen watchers, and the keyboard hook.
pub fn install_scale_change_guard(hwnd: HWND) {
    use winapi::um::winuser::{GetWindowLongPtrW, SetWindowLongPtrW, GWLP_WNDPROC};

    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` was null-checked above; `GetWindowLongPtrW(GWLP_WNDPROC)` returns the
    // current proc pointer (0 on a dead handle, which returns early), and `SetWindowLongPtrW`
    // installs this module's `scale_change_wndproc`, whose `extern "system"` ABI matches
    // `WNDPROC`.
    unsafe {
        let hook = scale_change_wndproc as *const () as usize as isize;
        let previous = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if previous == 0 || previous == hook {
            MAIN_VIEWER_HWND.store(hwnd as isize, Ordering::SeqCst);
            return;
        }
        PREVIOUS_WNDPROC.store(previous, Ordering::SeqCst);
        MAIN_VIEWER_HWND.store(hwnd as isize, Ordering::SeqCst);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hook);
    }
    install_app_icons(hwnd);
    remove_dwm_window_frame(hwnd);
    strip_thick_frame(hwnd);
    disable_window_transitions(hwnd);
    spawn_win_chord_watch(hwnd);
    spawn_fs_watch(hwnd);
    install_win_arrow_swallow();
}

/// Unhooks the window procedure; a no-op when no guard was installed.
pub fn remove_scale_change_guard(hwnd: HWND) {
    use winapi::um::winuser::{SetWindowLongPtrW, GWLP_WNDPROC};

    let previous = PREVIOUS_WNDPROC.swap(0, Ordering::SeqCst);
    if hwnd.is_null() || previous == 0 {
        return;
    }
    if MAIN_VIEWER_HWND.load(Ordering::SeqCst) == hwnd as isize {
        MAIN_VIEWER_HWND.store(0, Ordering::SeqCst);
    }
    // SAFETY: `previous` is the non-zero proc pointer read from this window by
    // `install_scale_change_guard` (0 returns above) and is restored onto `hwnd` only.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, previous);
    }
}

/// Refreshes the process `PATH` from the registry (HKLM + HKCU), merging with the current
/// process PATH. This makes DLL/plugin discovery resilient when the process is launched from
/// a parent process with a stale/sanitized environment (e.g., some browsers).
pub fn refresh_process_path_from_registry() {
    let Some(reg_path) = registry_effective_path() else {
        return;
    };

    let current = std::env::var("PATH").unwrap_or_default();
    let merged = merge_path_lists(&reg_path, &current);

    if merged != current {
        std::env::set_var("PATH", merged);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod cover_aspect_fit_tests {
    use super::{aspect_fit_destination, clamp_cover_source_crop, cover_blit_geometry};

    #[test]
    fn grow_from_floating_to_fullscreen_fills_the_height() {
        // 16:9 floating frame into a 21:9 fullscreen target: width-limited bars on both sides,
        // scaled up to fill the height instead of staying 1:1 in the middle.
        assert_eq!(
            aspect_fit_destination(1280, 720, 2560, 1080),
            Some((320, 0, 1920, 1080))
        );
    }

    #[test]
    fn shrink_from_fullscreen_to_floating_fills_the_width() {
        // 16:9 fullscreen frame back into a 4:3 floating target: scaled down to fill the width,
        // centred vertically instead of center-cropped.
        assert_eq!(
            aspect_fit_destination(2560, 1440, 800, 600),
            Some((0, 75, 800, 450))
        );
    }

    #[test]
    fn matching_aspect_uses_the_whole_target() {
        assert_eq!(
            aspect_fit_destination(1280, 720, 1280, 720),
            Some((0, 0, 1280, 720))
        );
    }

    #[test]
    fn degenerate_dimensions_have_no_destination() {
        assert_eq!(aspect_fit_destination(0, 720, 1280, 720), None);
        assert_eq!(aspect_fit_destination(1280, 0, 1280, 720), None);
        assert_eq!(aspect_fit_destination(1280, 720, 0, 720), None);
        assert_eq!(aspect_fit_destination(1280, 720, 1280, 0), None);
    }

    #[test]
    fn fullscreen_to_floating_cover_crops_baked_in_side_bars() {
        // 16:9 media in a 21:9 fullscreen frame: the frame's bars at x=0..440 and x=3000..3440
        // are outside the crop, so the floating target is filled edge to edge with media pixels.
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1200, 675, Some((440, 0, 2560, 1440))),
            Some(((440, 0, 2560, 1440), (0, 0, 1200, 675)))
        );
    }

    #[test]
    fn portrait_fullscreen_to_floating_cover_crops_wide_side_bars() {
        // 9:16 media fitted into 3440x1440: 810x1440 at x=1315, with all the rest background.
        assert_eq!(
            cover_blit_geometry(3440, 1440, 506, 900, Some((1315, 0, 810, 1440))),
            Some(((1315, 0, 810, 1440), (0, 0, 506, 900)))
        );
    }

    #[test]
    fn cropped_cover_geometry_aspect_fills_the_target_without_bars() {
        // The 16:9 crop into a 4:3 target keeps the full height and centre-crops the width to
        // 1920 at x=760, filling the target instead of letterboxing it into a 450px band.
        let cropped = cover_blit_geometry(3440, 1440, 800, 600, Some((440, 0, 2560, 1440)));
        assert_eq!(cropped, Some(((760, 0, 1920, 1440), (0, 0, 800, 600))));
        assert_ne!(cropped, cover_blit_geometry(3440, 1440, 800, 600, None));
    }

    #[test]
    fn zoomed_fullscreen_to_floating_cover_fills_the_target_without_bars() {
        // Zoomed-in fullscreen clamps the solo crop to the whole 3440x1440 (21:9) frame. Into a
        // 1920x1080 (16:9) floating target the aspect fit left 138px background bars top and
        // bottom; aspect-fill keeps the height and centre-crops the width to 2560 at x=440.
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 1080, Some((0, 0, 3440, 1440))),
            Some(((440, 0, 2560, 1440), (0, 0, 1920, 1080)))
        );
    }

    #[test]
    fn panned_fullscreen_crop_fills_the_target_within_the_crop_bounds() {
        // Panned fullscreen crop (2560x1340 at x=0, y=50) is wider than 16:9: the centre-cropped
        // source stays inside the supplied crop instead of sampling the fullscreen background.
        let geometry = cover_blit_geometry(3440, 1440, 1920, 1080, Some((0, 50, 2560, 1340)));
        assert_eq!(geometry, Some(((89, 50, 2382, 1340), (0, 0, 1920, 1080))));
        let ((src_x, src_y, src_w, src_h), _) = geometry.expect("cover geometry");
        assert!(src_x >= 0 && src_y >= 50);
        assert!(src_x + src_w <= 2560 && src_y + src_h <= 50 + 1340);
    }

    #[test]
    fn tall_crop_aspect_fills_wide_target_by_cropping_the_height() {
        // 9:16 crop into a 16:9 target keeps the full width and centre-crops the height to 456
        // at y=492 instead of barring the sides.
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 1080, Some((1315, 0, 810, 1440))),
            Some(((1315, 492, 810, 456), (0, 0, 1920, 1080)))
        );
    }

    #[test]
    fn exact_crop_aspect_fills_the_target_without_cropping() {
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 1080, Some((440, 0, 2560, 1440))),
            Some(((440, 0, 2560, 1440), (0, 0, 1920, 1080)))
        );
    }

    #[test]
    fn degenerate_cover_dimensions_have_no_geometry() {
        assert_eq!(
            cover_blit_geometry(3440, 1440, 0, 1080, Some((0, 0, 3440, 1440))),
            None
        );
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 0, Some((0, 0, 3440, 1440))),
            None
        );
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 1080, Some((10, 10, 0, 100))),
            None
        );
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1920, 1080, Some((10, 10, 100, -5))),
            None
        );
        assert_eq!(cover_blit_geometry(0, 1440, 1920, 1080, None), None);
        assert_eq!(cover_blit_geometry(3440, 0, 1920, 1080, None), None);
        assert_eq!(cover_blit_geometry(3440, 1440, 0, 1080, None), None);
        assert_eq!(cover_blit_geometry(3440, 1440, 1920, 0, None), None);
    }

    #[test]
    fn uncropped_cover_geometry_keeps_the_whole_frame_unchanged() {
        // Floating → Fullscreen and every other placement pass `None` and keep the existing fit.
        assert_eq!(
            cover_blit_geometry(2560, 1440, 800, 600, None),
            Some(((0, 0, 2560, 1440), (0, 75, 800, 450)))
        );
    }

    #[test]
    fn cover_source_crop_clamps_to_the_source_frame() {
        assert_eq!(
            clamp_cover_source_crop((3000, -10, 1000, 2000), 3440, 1440),
            Some((3000, 0, 440, 1440))
        );
        assert_eq!(
            clamp_cover_source_crop((-50, -50, 200, 300), 3440, 1440),
            Some((0, 0, 150, 250))
        );
        assert_eq!(clamp_cover_source_crop((0, 0, 0, 100), 3440, 1440), None);
        assert_eq!(
            clamp_cover_source_crop((5000, 0, 100, 100), 3440, 1440),
            None
        );
        assert_eq!(
            cover_blit_geometry(3440, 1440, 1200, 675, Some((5000, 0, 100, 100))),
            None
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
mod solid_cover_tests {
    use super::{drop_prepared_cover, prepare_solid_cover};
    use winapi::shared::windef::{HDC, HGDIOBJ};
    use winapi::um::wingdi::{GetCurrentObject, OBJ_BITMAP};

    #[test]
    fn solid_cover_selects_its_bitmap_into_the_dc_and_drops_cleanly() {
        let cover = prepare_solid_cover(4, 4).expect("solid cover");
        // SAFETY: `cover.dc` is the live memory DC owned by `cover`; GetCurrentObject only reads
        // which object of type OBJ_BITMAP is currently selected into it.
        let selected = unsafe { GetCurrentObject(cover.dc as HDC, OBJ_BITMAP) };
        assert_eq!(selected, cover.bitmap as HGDIOBJ);
        assert!(
            cover.previous_bitmap != 0 && cover.previous_bitmap != -1,
            "the previous selection must be recorded for the drop restore"
        );
        drop_prepared_cover(Some(cover));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod frame_theme_tests {
    use super::*;

    /// `COLORREF` is `0x00BBGGRR`, and getting the channel order backwards here would swap the
    /// app's light caption to a bluish tone and its dark one to a reddish tone, which reads as
    /// "the wrong theme" all over again.
    #[test]
    fn caption_colorrefs_use_windows_channel_order() {
        assert_eq!(rgb(0x12, 0x34, 0x56), 0x0056_3412);
        assert_eq!(rgb(255, 0, 0), 0x0000_00FF);
        assert_eq!(rgb(0, 0, 255), 0x00FF_0000);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod native_drag_tests {
    use super::*;

    fn unpack_points(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        (x, y)
    }

    #[test]
    fn pack_points_lparam_round_trips_signed_monitor_coordinates() {
        assert_eq!(unpack_points(pack_points_lparam(640, 480)), (640, 480));
        assert_eq!(
            unpack_points(pack_points_lparam(-1920, -1080)),
            (-1920, -1080)
        );
        assert_eq!(unpack_points(pack_points_lparam(3840, 1440)), (3840, 1440));
        assert_eq!(unpack_points(pack_points_lparam(-1, -1)), (-1, -1));
        assert_eq!(
            unpack_points(pack_points_lparam(i16::MIN as i32, i16::MAX as i32)),
            (i16::MIN as i32, i16::MAX as i32)
        );
    }

    #[test]
    fn paint_is_suppressed_only_during_a_pure_native_move() {
        assert!(should_suppress_paint_during_native_drag(true, false));
        assert!(!should_suppress_paint_during_native_drag(true, true));
        assert!(!should_suppress_paint_during_native_drag(false, false));
        assert!(!should_suppress_paint_during_native_drag(false, true));
    }

    #[test]
    fn moved_is_suppressed_only_inside_a_native_move_without_a_size_change() {
        use winapi::um::winuser::{SWP_NOMOVE, SWP_NOSIZE};

        assert!(should_suppress_moved_during_native_drag(true, SWP_NOSIZE));
        assert!(should_suppress_moved_during_native_drag(
            true,
            SWP_NOSIZE | SWP_NOMOVE
        ));
        assert!(!should_suppress_moved_during_native_drag(false, SWP_NOSIZE));
        assert!(!should_suppress_moved_during_native_drag(true, 0));
        assert!(!should_suppress_moved_during_native_drag(false, 0));
    }

    #[test]
    fn strip_thick_frame_from_style_removes_only_the_sizing_border() {
        use winapi::um::winuser::{
            WS_CAPTION, WS_MAXIMIZEBOX, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
        };

        let styled = WS_THICKFRAME | WS_CAPTION | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE;
        let (stripped, removed) = strip_thick_frame_from_style(styled);
        assert!(removed);
        assert_eq!(stripped & WS_THICKFRAME, 0);
        assert_eq!(
            stripped,
            WS_CAPTION | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE
        );

        let (unchanged, removed) = strip_thick_frame_from_style(stripped);
        assert!(!removed);
        assert_eq!(unchanged, stripped);
    }

    #[test]
    fn native_drag_stats_records_unique_flags_up_to_the_cap() {
        use winapi::um::winuser::{SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER};

        let mut stats = NativeDragStats::new(Instant::now());
        stats.record_windowposchanged(SWP_NOSIZE, true);
        stats.record_windowposchanged(SWP_NOSIZE, true);
        stats.record_windowposchanged(SWP_NOMOVE | SWP_NOZORDER, false);
        assert_eq!(stats.wpc_suppressed, 2);
        assert_eq!(stats.wpc_forwarded, 1);
        assert_eq!(stats.flags.len(), 2);

        for value in 0..10 {
            stats.record_windowposchanged(value, false);
        }
        assert_eq!(stats.flags.len(), NATIVE_DRAG_FLAG_CAP);
        assert_eq!(stats.wpc_suppressed, 2);
        assert_eq!(stats.wpc_forwarded, 11);
        assert_eq!(stats.wm_move, 0);
        assert_eq!(stats.wm_size, 0);
        assert_eq!(stats.wm_mousemove, 0);
        assert_eq!(stats.wm_paint, 0);
        assert_eq!(stats.wm_paint_suppressed, 0);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod dpi_change_tests {
    use super::*;
    use crate::window_geometry::Rect;

    fn mon1_window() -> Rect {
        Rect::new(1000, 400, 1000 + 1000, 400 + 800)
    }

    fn mon2_window_scaled() -> Rect {
        // The shell already rescaled the live rect to the destination display's 200% before
        // WM_DPICHANGED reaches the window procedure.
        Rect::new(4440, 400, 4440 + 2000, 400 + 1600)
    }

    #[test]
    fn dpi_change_guard_restores_the_previous_state_when_nested() {
        assert!(!in_dpi_change());
        assert_eq!(dpi_target_rect(), None);
        let outer_target = Rect::new(4440, 400, 5440, 1200);
        let inner_target = Rect::new(1000, 400, 2000, 1200);
        {
            let _outer = DpiChangeGuard::enter(Some(outer_target));
            assert!(in_dpi_change());
            assert_eq!(dpi_target_rect(), Some(outer_target));
            {
                let _inner = DpiChangeGuard::enter(Some(inner_target));
                assert!(in_dpi_change());
                assert_eq!(dpi_target_rect(), Some(inner_target));
            }
            assert!(
                in_dpi_change(),
                "a nested handler must not clear the outer guard"
            );
            assert_eq!(
                dpi_target_rect(),
                Some(outer_target),
                "a nested handler must restore the outer target"
            );
        }
        assert!(!in_dpi_change());
        assert_eq!(dpi_target_rect(), None);
    }

    #[test]
    fn restored_size_prefers_the_chord_anchor_over_the_scaled_live_rect() {
        let anchor = mon1_window();
        let live = mon2_window_scaled();

        assert_eq!(
            dpi_preserved_size(Some(anchor), Some(anchor), Some(live), true),
            Some(((1000, 800), true))
        );
    }

    #[test]
    fn restored_size_prefers_the_settled_rect_over_the_scaled_live_rect() {
        let settled = mon1_window();
        let live = mon2_window_scaled();

        assert_eq!(
            dpi_preserved_size(None, Some(settled), Some(live), false),
            Some(((1000, 800), true))
        );
        // Outside a chord a stale anchor is not the pre-move authority; settled is.
        let other_anchor = Rect::new(0, 0, 1200, 900);
        assert_eq!(
            dpi_preserved_size(Some(other_anchor), Some(settled), Some(live), false),
            Some(((1000, 800), true))
        );
    }

    #[test]
    fn restored_size_falls_back_to_the_live_rect_only_when_nothing_else_exists() {
        let live = mon2_window_scaled();
        assert_eq!(
            dpi_preserved_size(None, None, Some(live), false),
            Some(((2000, 1600), false))
        );
        // A degenerate anchor is ignored in favour of settled, then live.
        let empty = Rect::new(0, 0, 0, 0);
        assert_eq!(
            dpi_preserved_size(Some(empty), Some(mon1_window()), Some(live), true),
            Some(((1000, 800), true))
        );
        assert_eq!(
            dpi_preserved_size(Some(empty), None, Some(live), true),
            Some(((2000, 1600), false))
        );
        // A valid anchor is still a pre-move authority when no settled rect exists yet, so the
        // already-scaled live rect is never chosen over it.
        assert_eq!(
            dpi_preserved_size(Some(mon1_window()), None, Some(live), false),
            Some(((1000, 800), true))
        );
    }

    #[test]
    fn floating_target_uses_the_chord_position_and_anchor_size() {
        let target = dpi_floating_target(
            (1000, 800),
            Some((4440, 400)),
            (3000, 300),
            Some(Rect::new(3440, 0, 7280, 2160)),
        );
        assert_eq!(target, Rect::new(4440, 400, 5440, 1200));
    }

    #[test]
    fn floating_target_keeps_the_suggestion_clamped_to_the_suggested_work_area() {
        let work = Rect::new(3440, 0, 7280, 2112);
        // Right edge overflows the destination work area: pulled in by the window width.
        let target = dpi_floating_target((1000, 800), None, (6800, 2100), Some(work));
        assert_eq!(target, Rect::new(6280, 2100, 7280, 2900));
        // Top above the work area is clamped to its top; a fitting window is left where asked.
        let clamped = dpi_floating_target((1000, 800), None, (4000, -300), Some(work));
        assert_eq!(clamped, Rect::new(4000, 0, 5000, 800));
        let unchanged = dpi_floating_target((1000, 800), None, (4000, 300), Some(work));
        assert_eq!(unchanged, Rect::new(4000, 300, 5000, 1100));
    }

    #[test]
    fn cross_monitor_cloak_arm_never_takes_over_another_owners_cloak() {
        assert_eq!(
            cross_monitor_cloak_arm_decision(false, true, false, false),
            CrossMonitorCloakArm::CloakAndArm
        );
        assert_eq!(
            cross_monitor_cloak_arm_decision(true, true, true, false),
            CrossMonitorCloakArm::Retarget,
            "an already-armed tracker retargets without checking the cloak bit again"
        );
        assert_eq!(
            cross_monitor_cloak_arm_decision(false, true, true, false),
            CrossMonitorCloakArm::Skip,
            "a window another owner already cloaked is left alone"
        );
        assert_eq!(
            cross_monitor_cloak_arm_decision(false, false, false, false),
            CrossMonitorCloakArm::Skip,
            "a hidden window is never cloaked"
        );
        assert_eq!(
            cross_monitor_cloak_arm_decision(false, true, false, true),
            CrossMonitorCloakArm::Skip,
            "an active floating zoom stage owns the cloak"
        );
    }

    #[test]
    fn cloak_never_arms_without_a_showable_cover_or_over_an_external_owner() {
        assert!(
            !may_cloak_behind_cover(false, true, false, false),
            "no cover on screen means the main window must never be cloaked"
        );
        assert!(may_cloak_behind_cover(true, true, false, false));
        assert!(
            !may_cloak_behind_cover(true, true, true, false),
            "another owner's cloak is never stolen"
        );
        assert!(
            !may_cloak_behind_cover(true, true, false, true),
            "the floating zoom stage owns the cloak"
        );
        assert!(!may_cloak_behind_cover(true, false, false, false));
    }

    #[test]
    fn covered_transition_waits_for_two_frames_then_reveals_through_uncloak_under_ghost() {
        let target = Rect::new(4440, 400, 5440, 1200);
        let now = std::time::Instant::now();
        let new_state = || TransitionCloakState {
            active: true,
            generation: 7,
            target,
            armed_at: Some(now),
            placed: true,
            painted_at_target: 0,
            last_frame_ready: false,
            owns_cloak: true,
            cover_shown: true,
            uncloak_at: None,
            painted_at_uncloak: 0,
            external_owner: false,
        };
        let mut state = new_state();
        assert_eq!(
            state.plan_step(now, true, false, true),
            CoveredTransitionStep::Wait,
            "no frames at target yet"
        );
        state.note_frame(true, true);
        assert_eq!(
            state.plan_step(now, true, false, true),
            CoveredTransitionStep::Wait,
            "one frame at target is not enough"
        );
        state.note_frame(true, true);
        assert_eq!(
            state.plan_step(now, true, false, true),
            CoveredTransitionStep::UncloakUnderGhost,
            "two final frames at target uncloak underneath the opaque ghost"
        );
        assert_eq!(
            state.plan_step(now, true, false, true),
            CoveredTransitionStep::Wait,
            "phase two waits for one frame painted while uncloaked"
        );
        state.note_frame(true, true);
        assert_eq!(
            state.plan_step(now, true, false, true),
            CoveredTransitionStep::HideGhost,
            "the uncloaked frame lets the ghost come down"
        );
        assert!(!state.active);

        // Readiness gates: placement, rectangle match, frame readiness and count all matter.
        let ready_decision =
            |placed, rect_matches, frame_ready, painted, owns, external, visible| {
                covered_transition_step_decision(
                    CoveredTransitionPhase::CloakedBehindCover,
                    placed,
                    rect_matches,
                    frame_ready,
                    painted,
                    false,
                    owns,
                    external,
                    visible,
                    false,
                    false,
                )
            };
        assert_eq!(
            ready_decision(true, true, true, 1, true, false, true),
            CoveredTransitionStep::Wait
        );
        assert_eq!(
            ready_decision(false, true, true, 2, true, false, true),
            CoveredTransitionStep::Wait
        );
        assert_eq!(
            ready_decision(true, false, true, 2, true, false, true),
            CoveredTransitionStep::Wait
        );
        assert_eq!(
            ready_decision(true, true, false, 2, true, false, true),
            CoveredTransitionStep::Wait
        );
        assert_eq!(
            ready_decision(true, true, true, 2, true, false, true),
            CoveredTransitionStep::UncloakUnderGhost
        );
        assert_eq!(
            ready_decision(true, true, true, 2, true, true, true),
            CoveredTransitionStep::ReleaseWithoutUncloak,
            "an external owner's cloak is never uncloaked"
        );
        assert_eq!(
            ready_decision(true, true, true, 2, false, false, true),
            CoveredTransitionStep::ReleaseWithoutUncloak,
            "a cloak this tracker did not apply is never cleared"
        );
        assert_eq!(
            ready_decision(true, true, true, 2, true, false, false),
            CoveredTransitionStep::ReleaseWithoutUncloak,
            "a hidden window is released without uncloaking"
        );

        // Phase two also obeys its sub-timeout.
        assert_eq!(
            covered_transition_step_decision(
                CoveredTransitionPhase::UncloakedUnderGhost,
                true,
                true,
                true,
                2,
                false,
                true,
                false,
                true,
                false,
                false
            ),
            CoveredTransitionStep::Wait
        );
        assert_eq!(
            covered_transition_step_decision(
                CoveredTransitionPhase::UncloakedUnderGhost,
                true,
                true,
                true,
                2,
                false,
                true,
                false,
                true,
                false,
                true
            ),
            CoveredTransitionStep::HideGhost
        );
    }

    #[test]
    fn covered_transition_respects_the_timeout_cap_at_250ms() {
        assert_eq!(TRANSITION_CLOAK_CAP, std::time::Duration::from_millis(250));
        assert!(TRANSITION_CLOAK_CAP > std::time::Duration::from_millis(120));
        let now = std::time::Instant::now();
        let mut state = TransitionCloakState {
            active: true,
            generation: 1,
            target: Rect::new(0, 0, 1920, 1080),
            armed_at: Some(now),
            placed: false,
            painted_at_target: 0,
            last_frame_ready: false,
            owns_cloak: true,
            cover_shown: true,
            uncloak_at: None,
            painted_at_uncloak: 0,
            external_owner: false,
        };
        assert_eq!(
            state.plan_step(now, false, false, true),
            CoveredTransitionStep::Wait
        );
        let after_cap = now + TRANSITION_CLOAK_CAP + std::time::Duration::from_millis(1);
        assert_eq!(
            state.plan_step(after_cap, false, false, true),
            CoveredTransitionStep::UncloakUnderGhost,
            "the 250ms cap forces the reveal even with no painted frame"
        );
        assert_eq!(
            state.plan_step(after_cap, false, false, true),
            CoveredTransitionStep::HideGhost,
            "an expired cap also ends the uncloaked-under-ghost phase"
        );
        assert!(!state.active);
    }

    #[test]
    fn fallback_solid_cover_works_when_screenshot_capture_is_unavailable() {
        assert_eq!(
            cover_source_choice(false, true),
            Some(CoverSource::SolidFallback),
            "no screenshot frame: the solid background cover stands in"
        );
        assert_eq!(
            cover_source_choice(true, true),
            Some(CoverSource::Screenshot)
        );
        assert_eq!(cover_source_choice(false, false), None);
        // COLORREF 0x00BBGGRR = (R 0x11, G 0x22, B 0x33) -> opaque DIB word 0xFFRRGGBB.
        assert_eq!(solid_cover_pixel(0x0033_2211), 0xFF11_2233);
    }

    #[test]
    fn stale_ghost_down_generation_never_hides_a_newer_cover() {
        assert!(ghost_down_matches_generation(Some(9), 9));
        assert!(
            !ghost_down_matches_generation(Some(9), 8),
            "an older safety timer must not hide a newer cover"
        );
        assert!(!ghost_down_matches_generation(None, 9));
        assert!(safety_timeout_uncloaks(true, false, true));
        assert!(!safety_timeout_uncloaks(false, false, true));
        assert!(!safety_timeout_uncloaks(true, true, true));
        assert!(!safety_timeout_uncloaks(true, false, false));
    }

    #[test]
    fn syscommand_classifier_covers_maximize_restore_and_masked_low_bits() {
        use winapi::um::winuser::{SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE};

        let maximize = SC_MAXIMIZE as WPARAM;
        assert_eq!(
            classify_syscommand(maximize, false, false, false, false),
            NativeSysCommand::CoveredMaximize
        );
        assert_eq!(
            classify_syscommand(maximize | 0x0005, false, false, false, false),
            NativeSysCommand::CoveredMaximize,
            "the low four bits of wparam are masked like Windows does"
        );
        assert_eq!(
            classify_syscommand(maximize, true, false, false, false),
            NativeSysCommand::Pass,
            "an already zoomed window has nothing to maximize"
        );
        assert_eq!(
            classify_syscommand(maximize, false, false, true, false),
            NativeSysCommand::RefuseMaximize,
            "Win+Up is the shell chord and stays refused"
        );

        let restore = SC_RESTORE as WPARAM;
        assert_eq!(
            classify_syscommand(restore, true, false, false, false),
            NativeSysCommand::CoveredRestore
        );
        assert_eq!(
            classify_syscommand(restore | 0x000F, true, false, false, false),
            NativeSysCommand::CoveredRestore,
            "low bits are masked for restore too"
        );
        assert_eq!(
            classify_syscommand(restore, false, true, false, false),
            NativeSysCommand::Pass,
            "restore from minimized is left untouched"
        );
        assert_eq!(
            classify_syscommand(restore, false, true, true, false),
            NativeSysCommand::Pass,
            "Win+Down restore from minimized is left untouched"
        );
        assert_eq!(
            classify_syscommand(SC_MINIMIZE as WPARAM, false, false, false, false),
            NativeSysCommand::Pass,
            "minimize is left untouched"
        );
        assert_eq!(
            classify_syscommand(maximize, false, false, false, true),
            NativeSysCommand::Pass,
            "a nested command inside our own covered call passes through"
        );
    }

    #[test]
    fn size_change_crosses_a_display_ignores_zero_minimize_size() {
        *LAST_SIZE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((1280, 720));
        assert!(!size_change_crosses_a_display(std::ptr::null_mut(), 0, 0));
        assert_eq!(
            *LAST_SIZE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            Some((1280, 720)),
            "a 0x0 minimize WM_SIZE must not corrupt LAST_SIZE"
        );
        *LAST_SIZE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    #[test]
    fn rect_match_tolerance_keeps_painted_and_placement_checks_distinct() {
        let target = Rect::new(4440, 400, 5440, 1200);
        let exact = RECT {
            left: 4440,
            top: 400,
            right: 5440,
            bottom: 1200,
        };
        let one_off = RECT {
            left: 4441,
            top: 400,
            right: 5441,
            bottom: 1200,
        };
        let far = RECT {
            left: 4443,
            top: 400,
            right: 5443,
            bottom: 1200,
        };
        assert!(rect_matches_within(exact, target, 0));
        assert!(!rect_matches_within(one_off, target, 0));
        assert!(rect_matches_within(one_off, target, 2));
        assert!(!rect_matches_within(far, target, 2));
    }

    #[test]
    fn fullscreen_target_follows_the_stored_work_area_mode() {
        let info = MonitorBox {
            monitor: RECT {
                left: 3440,
                top: 0,
                right: 7280,
                bottom: 2160,
            },
            work: RECT {
                left: 3440,
                top: 0,
                right: 7280,
                bottom: 2112,
            },
            dpi_x: 192,
        };

        let full = fullscreen_target_for(info, false);
        assert_eq!(
            (full.left, full.top, full.width(), full.height()),
            (3440, 0, 3840, 2160)
        );
        let work = fullscreen_target_for(info, true);
        assert_eq!(
            (work.left, work.top, work.width(), work.height()),
            (3440, 0, 3840, 2112)
        );
    }

    #[test]
    fn active_maximize_uses_the_installed_viewer_hwnd_not_the_foreground_window() {
        assert_eq!(viewer_maximized_target(0), None);
        let installed = 0x1234isize;
        assert_eq!(viewer_maximized_target(installed), Some(installed as HWND));
    }

    #[test]
    fn chord_placements_route_only_the_main_viewer_through_wm_place_rect() {
        let main = 0x1234 as HWND;
        let side = 0x5678 as HWND;
        assert!(chord_placement_must_post_to_ui(main, Some(main)));
        assert!(
            !chord_placement_must_post_to_ui(side, Some(main)),
            "side-window chord moves stay direct and never touch ghost APIs off-thread"
        );
        assert!(!chord_placement_must_post_to_ui(main, None));
        assert!(!chord_placement_must_post_to_ui(
            std::ptr::null_mut(),
            Some(main)
        ));
    }

    #[test]
    fn zoom_dpi_change_preserves_the_zoom_settle_target_and_skips_stale_normal_target() {
        let zoom_target = Rect::new(4440, 400, 5440, 1200);
        let stale_normal = DpiTarget {
            rect: Rect::new(1000, 400, 2000, 1200),
            restored: true,
            fullscreen: false,
        };
        let mut normal_consulted = false;
        let chosen = choose_dpi_target(true, Some(zoom_target), || {
            normal_consulted = true;
            Some(stale_normal)
        });
        assert!(!normal_consulted);
        assert_eq!(
            chosen,
            Some(DpiTarget {
                rect: zoom_target,
                restored: false,
                fullscreen: false,
            })
        );

        // A zoom session without a recorded settle target must not fall back to the stale
        // chord/settled rectangle either.
        let mut normal_consulted = false;
        let chosen = choose_dpi_target(true, None, || {
            normal_consulted = true;
            Some(stale_normal)
        });
        assert!(!normal_consulted);
        assert_eq!(chosen, None);

        // Outside a zoom session the normal geometry path is used unchanged.
        let mut normal_consulted = false;
        let chosen = choose_dpi_target(false, Some(zoom_target), || {
            normal_consulted = true;
            Some(stale_normal)
        });
        assert!(normal_consulted);
        assert_eq!(chosen, Some(stale_normal));
    }

    #[test]
    fn failed_placement_post_rolls_back_the_queued_rect_for_retries() {
        let slot = std::sync::Mutex::new(None);
        let rect = Rect::new(100, 120, 1100, 820);

        let posted = post_window_rect_into(&slot, rect, true, || false);
        assert!(!posted);
        assert!(
            slot.lock().unwrap().is_none(),
            "a failed PostMessageW must clear the queued rect"
        );

        // The identical retry must reach PostMessageW again instead of deduping as a
        // false-success no-op.
        let mut posted_again = false;
        let posted = post_window_rect_into(&slot, rect, true, || {
            posted_again = true;
            true
        });
        assert!(posted);
        assert!(
            posted_again,
            "the identical retry after a failed post must post again"
        );
        assert!(slot.lock().unwrap().is_some());

        // With the same request still queued, an identical retry stays a no-op success.
        let mut reposted = false;
        let posted = post_window_rect_into(&slot, rect, true, || {
            reposted = true;
            true
        });
        assert!(posted);
        assert!(!reposted, "an identical queued request must not post twice");
    }

    #[test]
    fn covered_transition_cancel_uncloaks_before_hiding_the_ghost() {
        let steps = std::cell::RefCell::new(Vec::new());
        reveal_before_hiding_ghost(
            true,
            || steps.borrow_mut().push("uncloak"),
            || steps.borrow_mut().push("flush"),
            || steps.borrow_mut().push("hide_ghost"),
        );
        assert_eq!(
            steps.into_inner(),
            ["uncloak", "flush", "hide_ghost"],
            "main_hwnd must be uncloaked and composed underneath the ghost before the ghost hides"
        );

        let steps = std::cell::RefCell::new(Vec::new());
        reveal_before_hiding_ghost(
            false,
            || steps.borrow_mut().push("uncloak"),
            || steps.borrow_mut().push("flush"),
            || steps.borrow_mut().push("hide_ghost"),
        );
        assert_eq!(
            steps.into_inner(),
            ["hide_ghost"],
            "without an owned cloak only the ghost hides"
        );
    }
}
