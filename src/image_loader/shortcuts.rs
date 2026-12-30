//! Windows `.lnk` resolution for folder shortcuts (COM `IShellLinkW` -> PIDL ->
//! `SHGetPathFromIDListEx`).

#![allow(unused_imports)]

use super::*;

use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use jwalk::WalkDir;
use memmap2::MmapOptions;
use rayon::slice::ParallelSliceMut;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[cfg(target_os = "windows")]
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::{IShellLinkW, SHGetPathFromIDListEx, ShellLink, GPFIDL_DEFAULT},
    },
};
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::image::Image as ZuneImage;

/// Resolve a `.lnk` file to its target directory, or `None` when the path is not an existing
/// `.lnk`, the link does not resolve, or its target is not a directory. COM is initialised
/// per call (apartment-threaded) and balanced with `CoUninitialize` only when this call is
/// the one that initialised it; non-`.lnk` paths bail before touching COM (hot in directory
/// scans).
#[cfg(target_os = "windows")]
pub(crate) fn resolve_windows_folder_shortcut_target(path: &Path) -> Option<PathBuf> {
    if !path.is_file() || !extension_is(path, "lnk") {
        return None;
    }

    let mut should_uninitialize = false;
    // SAFETY: FFI call with a null reserved pointer; any HRESULT is valid to observe.
    // S_OK / S_FALSE (`is_ok`) mean this thread now holds a COM init that must be balanced
    // by `CoUninitialize`; `RPC_E_CHANGED_MODE` means COM is already up in another apartment
    // model (usable, nothing to balance); any other failure bails out.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_ok() {
        should_uninitialize = true;
    } else if hr != RPC_E_CHANGED_MODE {
        return None;
    }

    let resolved = (|| {
        let shell_link: IShellLinkW =
            // SAFETY: COM is initialized on this thread above (or was already); `ShellLink`
            // is the in-proc ShellLink coclass and windows-rs returns an owned interface
            // (refcount released on Drop) or an error.
            unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let persist_file: IPersistFile = shell_link.cast().ok()?;

        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide_path` is NUL-terminated (`chain(once(0))`) and alive for the call;
        // `persist_file` is a valid interface cast from the link above; STGM_READ only loads.
        // windows-rs maps a failed HRESULT to `Err`.
        unsafe { persist_file.Load(PCWSTR(wide_path.as_ptr()), STGM_READ) }.ok()?;

        // SAFETY: `shell_link` is a valid live interface; the returned PIDL is owned by the
        // caller and freed with `CoTaskMemFree` below (a null PIDL, possible when the link
        // carries no IDList, is a documented no-op for `CoTaskMemFree`).
        let pidl = unsafe { shell_link.GetIDList() }.ok()?;
        let mut raw_target = vec![0_u16; 32_768];
        let resolved =
            // SAFETY: `pidl` is the PIDL just returned by `GetIDList`; `raw_target` is a valid
            // writable 32_768-element buffer whose length windows-rs passes as `cchPath`;
            // `GPFIDL_DEFAULT` requests the plain filesystem path.
            // (A null PIDL is not expected on this success path.)
            unsafe { SHGetPathFromIDListEx(pidl as *const _, &mut raw_target, GPFIDL_DEFAULT) }
                .as_bool();
        // SAFETY: `pidl` came from `GetIDList` on the shell task allocator and this is its
        // single `CoTaskMemFree`; it is not used afterwards (null is a no-op).
        unsafe {
            CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
        }
        if !resolved {
            return None;
        }

        let target_len = raw_target.iter().position(|ch| *ch == 0).unwrap_or(0);
        if target_len == 0 {
            return None;
        }

        let target = PathBuf::from(String::from_utf16_lossy(&raw_target[..target_len]));
        if target.is_dir() {
            Some(target)
        } else {
            None
        }
    })();

    if should_uninitialize {
        // SAFETY: only true when the `CoInitializeEx` above returned S_OK/S_FALSE on this
        // same thread, and nothing returns early between them (the closure runs to
        // completion), so this balances this thread's COM refcount exactly once.
        unsafe {
            CoUninitialize();
        }
    }

    resolved
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn resolve_windows_folder_shortcut_target(_path: &Path) -> Option<PathBuf> {
    None
}

/// Resolve a Windows `.lnk` shortcut that targets a directory.
/// Returns `None` when the path is not a supported folder shortcut.
pub fn resolve_folder_shortcut_target(path: &Path) -> Option<PathBuf> {
    resolve_windows_folder_shortcut_target(path)
}
