//! App icon: Windows MSVC reads the 256 px frame from the exe resource (`winres::set_icon`,
//! id 1); non-Windows targets decode `assets/icon.ico` via `include_bytes!`. Unavailable or
//! undecodable icons fall back to a 64x64 procedural photo-frame glyph.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

#[cfg(not(windows))]
pub(crate) fn build_app_icon() -> egui::IconData {
    pub(crate) static ICON_ICO: &[u8] = include_bytes!("../../../assets/icon.ico");

    if let Ok(img) = image::load_from_memory(ICON_ICO) {
        let rgba_img = img.to_rgba8();
        let (width, height) = rgba_img.dimensions();
        return egui::IconData {
            rgba: rgba_img.into_raw(),
            width,
            height,
        };
    }

    build_fallback_icon()
}

/// On Windows MSVC builds the exe's `.rsrc` already carries the whole multi-size `.ico`
/// (`build.rs` `winres::set_icon`, resource id 1), so read the 256 px frame back instead of
/// embedding a second copy in `.rdata`; non-MSVC Windows builds have no resource -> fallback.
#[cfg(windows)]
pub(crate) fn build_app_icon() -> egui::IconData {
    load_embedded_app_icon(256).unwrap_or_else(build_fallback_icon)
}

#[cfg(windows)]
fn load_embedded_app_icon(size: u32) -> Option<egui::IconData> {
    use winapi::shared::windef::{HGDIOBJ, HICON};
    use winapi::um::libloaderapi::GetModuleHandleW;
    use winapi::um::wingdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use winapi::um::winnt::LPCWSTR;
    use winapi::um::winuser::{
        DestroyIcon, GetIconInfo, LoadImageW, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
        MAKEINTRESOURCEW,
    };

    // Resource id embedded by build.rs (winres::set_icon; MSVC builds only).
    const APP_ICON_RESOURCE: u16 = 1;

    let size = i32::try_from(size).ok().filter(|&side| side > 0)?;

    // SAFETY: Win32 FFI on validated values: `GetModuleHandleW(NULL)` returns the current exe
    // module (null checked); `MAKEINTRESOURCEW(1)` is an integer resource atom passed to
    // `LoadImageW` (never dereferenced), HICON null-checked; `GetIconInfo` gets zeroed stack
    // `ICONINFO` and creates `hbmColor`/`hbmMask` owned here, deleted (null-checked) after the
    // pixel copy; `DestroyIcon` gets the same non-null HICON. `size` was validated positive above.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if module.is_null() {
            return None;
        }

        let hicon = LoadImageW(
            module,
            MAKEINTRESOURCEW(APP_ICON_RESOURCE) as LPCWSTR,
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        );
        if hicon.is_null() {
            return None;
        }

        let mut info: ICONINFO = std::mem::zeroed();
        let have_info = GetIconInfo(hicon as HICON, &mut info) != 0;
        let icon = if have_info {
            color_bitmap_to_icon_data(info.hbmColor)
        } else {
            None
        };
        if have_info {
            if !info.hbmColor.is_null() {
                DeleteObject(info.hbmColor as HGDIOBJ);
            }
            if !info.hbmMask.is_null() {
                DeleteObject(info.hbmMask as HGDIOBJ);
            }
        }
        DestroyIcon(hicon as HICON);
        icon
    }
}

// SAFETY: `hbm_color` must be null or a live HBITMAP not selected into any DC (GetDIBits rule)
// for the duration of the call. Synchronous queries only (`GetObjectW`/`GetDIBits`); sizes come
// from checked-positive `BITMAP` dims -> `w*h*4` buffer matches 32bpp BI_RGB top-down rows
// (DWORD-aligned); `BITMAPINFO` is zeroed on the stack; no pointers are retained past the call.
#[cfg(windows)]
unsafe fn color_bitmap_to_icon_data(
    hbm_color: winapi::shared::windef::HBITMAP,
) -> Option<egui::IconData> {
    use winapi::shared::windef::HGDIOBJ;
    use winapi::um::wingdi::{
        CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };

    if hbm_color.is_null() {
        return None;
    }

    let mut bitmap: BITMAP = std::mem::zeroed();
    if GetObjectW(
        hbm_color as HGDIOBJ,
        std::mem::size_of::<BITMAP>() as i32,
        &mut bitmap as *mut BITMAP as *mut _,
    ) == 0
    {
        return None;
    }
    let width = bitmap.bmWidth;
    let height = bitmap.bmHeight;
    if width <= 0 || height <= 0 {
        return None;
    }

    // Negative `biHeight` asks for top-down rows: the same order as the RGBA buffer, not an
    // upside-down copy.
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..std::mem::zeroed()
    };

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let mut pixels = vec![0u8; pixel_count.checked_mul(4)?];

    let hdc = CreateCompatibleDC(std::ptr::null_mut());
    if hdc.is_null() {
        return None;
    }
    let copied = GetDIBits(
        hdc,
        hbm_color,
        0,
        height as u32,
        pixels.as_mut_ptr() as *mut _,
        &mut bmi,
        DIB_RGB_COLORS,
    );
    DeleteDC(hdc);
    if copied == 0 {
        return None;
    }

    // GDI returns BGRA (the icon's color bitmap carries the alpha channel); egui wants RGBA.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    Some(egui::IconData {
        rgba: pixels,
        width: width as u32,
        height: height as u32,
    })
}

#[allow(clippy::nonminimal_bool)]
pub(crate) fn build_fallback_icon() -> egui::IconData {
    let w: usize = 64;
    let h: usize = 64;
    let mut rgba = vec![0u8; w * h * 4];

    // "Photo frame" glyph: white (alpha 235) strokes on a transparent 64x64 canvas.
    let set_px = |rgba: &mut [u8], x: usize, y: usize, r: u8, g: u8, b: u8, a: u8| {
        let idx = (y * w + x) * 4;
        rgba[idx] = r;
        rgba[idx + 1] = g;
        rgba[idx + 2] = b;
        rgba[idx + 3] = a;
    };

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let border = 6.0;
            let left = border;
            let right = (w as f32) - border;
            let top = border;
            let bottom = (h as f32) - border;

            let on_border = (fx >= left && fx <= right && (fy - top).abs() < 1.2)
                || (fx >= left && fx <= right && (fy - bottom).abs() < 1.2)
                || (fy >= top && fy <= bottom && (fx - left).abs() < 1.2)
                || (fy >= top && fy <= bottom && (fx - right).abs() < 1.2);

            let sun_cx = right - 12.0;
            let sun_cy = top + 12.0;
            let d2 = (fx - sun_cx) * (fx - sun_cx) + (fy - sun_cy) * (fy - sun_cy);
            let on_sun = d2 <= 5.5 * 5.5;

            let line_y = bottom - (fx - left) * 0.55;
            let on_mountain = fx >= left + 4.0
                && fx <= right - 6.0
                && (fy - line_y).abs() < 1.2
                && fy <= bottom - 6.0;

            if on_border || on_sun || on_mountain {
                set_px(&mut rgba, x, y, 255, 255, 255, 235);
            }
        }
    }

    egui::IconData {
        rgba,
        width: w as u32,
        height: h as u32,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// On Windows MSVC the icon comes from the embedded `.rsrc` frame, not an `include_bytes!`
    /// copy. Assert it is that 256 px RGBA frame, with real alpha and the right way up.
    #[test]
    fn windows_app_icon_is_loaded_from_the_embedded_resource() {
        let icon = build_app_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(
            icon.rgba.len(),
            (icon.width as usize) * (icon.height as usize) * 4
        );
        assert!(
            icon.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0),
            "icon has no opaque pixel"
        );

        let pixel = |x: u32, y: u32| {
            let offset = ((y * icon.width + x) * 4) as usize;
            &icon.rgba[offset..offset + 4]
        };
        // Top-down rows: the artwork's bright top must not be flipped to the bottom.
        let top = pixel(icon.width / 2, 0);
        let bottom = pixel(icon.width / 2, icon.height - 1);
        assert!(top[3] > 0 && bottom[3] > 0);
        assert!(
            top[0] > bottom[0],
            "icon appears upside down: top={top:?} bottom={bottom:?}"
        );
        // RGBA order: the transparent corners and opaque centre carry alpha in byte 3.
        assert_eq!(pixel(0, 0)[3], 0);
        assert_eq!(pixel(icon.width / 2, icon.height / 2)[3], 255);
    }
}
