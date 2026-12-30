//! OS glue: CJK/subtitle system fonts, shell open/reveal/clipboard, file associations, Recycle Bin.

#![allow(unused_imports)]

use crate::app::*;
use crate::config::SubtitleFontFamily;
use crate::prelude::*;

/// CJK fallback font files in priority order, as `(font name, file name)`.
/// Only file names live here: `WINDIR` is resolved at load time, so no drive path is baked in.
pub(crate) fn windows_cjk_font_candidates() -> [(&'static str, &'static str); 6] {
    [
        // Japanese
        ("cjk_meiryo", "meiryo.ttc"),
        ("cjk_msgothic", "msgothic.ttc"),
        // Simplified Chinese
        ("cjk_msyh", "msyh.ttc"),
        // Traditional Chinese
        ("cjk_msjh", "msjh.ttc"),
        // Korean
        ("cjk_malgun", "malgun.ttf"),
        // Broad fallback (varies by Windows install)
        ("cjk_segoeui", "segoeui.ttf"),
    ]
}

/// The Windows fonts directory, when the process can see `WINDIR`.
fn windows_fonts_dir() -> Option<PathBuf> {
    std::env::var_os("WINDIR").map(|dir| PathBuf::from(dir).join("Fonts"))
}

/// Font file candidates for one system subtitle family: regular faces, then bold faces;
/// the first existing file wins (a missing Georgia still gets Times New Roman).
pub(crate) fn subtitle_font_file_candidates(
    family: SubtitleFontFamily,
) -> Option<(&'static [&'static str], &'static [&'static str])> {
    match family {
        SubtitleFontFamily::Default | SubtitleFontFamily::Monospace => None,
        SubtitleFontFamily::SansSerif => Some((&["segoeui.ttf"], &["segoeuib.ttf"])),
        SubtitleFontFamily::CleanSans => Some((&["arial.ttf"], &["arialbd.ttf"])),
        SubtitleFontFamily::WideSans => Some((&["verdana.ttf"], &["verdanab.ttf"])),
        SubtitleFontFamily::Serif => Some((
            &["georgia.ttf", "times.ttf"],
            &["georgiab.ttf", "timesbd.ttf"],
        )),
    }
}

/// One subtitle family's loaded faces, already wrapped so the font set can be rebuilt cheaply.
#[derive(Clone)]
pub(crate) struct SubtitleFontData {
    pub(crate) regular: Arc<egui::FontData>,
    pub(crate) bold: Option<Arc<egui::FontData>>,
}

pub(crate) fn load_windows_cjk_font_data() -> Vec<(String, Vec<u8>)> {
    let Some(fonts_dir) = windows_fonts_dir() else {
        return Vec::new();
    };
    windows_cjk_font_candidates()
        .iter()
        .filter_map(|(name, file)| {
            std::fs::read(fonts_dir.join(file))
                .ok()
                .map(|bytes| ((*name).to_owned(), bytes))
        })
        .collect()
}

/// Reads the requested family's regular face (and bold face when shipped) from the system.
/// Blocking file IO: callers run it on a background thread.
pub(crate) fn load_windows_subtitle_font_data(
    family: SubtitleFontFamily,
) -> Option<SubtitleFontData> {
    let fonts_dir = windows_fonts_dir()?;
    let (regular_names, bold_names) = subtitle_font_file_candidates(family)?;
    let read_first = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| std::fs::read(fonts_dir.join(name)).ok())
    };
    Some(SubtitleFontData {
        regular: Arc::new(egui::FontData::from_owned(read_first(regular_names)?)),
        bold: read_first(bold_names).map(|bytes| Arc::new(egui::FontData::from_owned(bytes))),
    })
}

/// Builds the complete egui font set: epaint's defaults, every loaded CJK font, and the chosen
/// subtitle face with its bold variant.
///
/// Custom families (`subtitle:*`) get the loaded CJK fonts plus `Ubuntu-Light` and `egui-icons`
/// as fallbacks so a chosen face (Arial, Georgia) never turns a CJK character or `♪` into tofu;
/// Hack keeps CJK through the Monospace append in the loop above. Default/Monospace take the
/// early return: they use the built-in families as-is. The bold family name is always
/// registered (falling back to the regular chain when the bold file is missing), so a bold
/// run never asks for a family that does not exist.
pub(crate) fn build_font_definitions(
    cjk: &[(String, Arc<egui::FontData>)],
    subtitle: Option<(
        SubtitleFontFamily,
        Arc<egui::FontData>,
        Option<Arc<egui::FontData>>,
    )>,
) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();

    for (name, data) in cjk {
        fonts.font_data.insert(name.clone(), data.clone());
        // CJK fonts go first in Proportional so they win for the glyphs they contain, and last
        // in Monospace where Hack stays the primary face.
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            if !family.iter().any(|loaded| loaded == name) {
                family.insert(0, name.clone());
            }
        }
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            if !family.iter().any(|loaded| loaded == name) {
                family.push(name.clone());
            }
        }
    }

    let Some((subtitle_family, regular, bold)) = subtitle else {
        return fonts;
    };
    let egui::FontFamily::Name(family_name) = subtitle_family.egui_family(false) else {
        return fonts;
    };

    let regular_name = format!("{family_name}:regular");
    let bold_name = format!("{family_name}:bold");
    fonts.font_data.insert(regular_name.clone(), regular);
    if let Some(bold) = bold.clone() {
        fonts.font_data.insert(bold_name.clone(), bold);
    }

    let mut fallbacks: Vec<String> = cjk.iter().map(|(name, _)| name.clone()).collect();
    fallbacks.push("Ubuntu-Light".to_owned());
    fallbacks.push("egui-icons".to_owned());

    let mut regular_chain = vec![regular_name];
    regular_chain.extend(fallbacks.iter().cloned());

    let mut bold_chain = Vec::with_capacity(fallbacks.len() + 2);
    if bold.is_some() {
        bold_chain.push(bold_name);
    }
    bold_chain.extend(regular_chain.iter().cloned());
    bold_chain.extend(fallbacks);

    fonts
        .families
        .insert(egui::FontFamily::Name(family_name.clone()), regular_chain);
    fonts.families.insert(
        egui::FontFamily::Name(format!("{family_name}:bold").into()),
        bold_chain,
    );
    fonts
}

pub(crate) fn open_path_in_default_app(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(|_| ())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
}

/// Shows the shell's own "Open with" picker for `path` (same dialog Explorer uses).
///
/// `SHOpenWithDialog` lists the apps the file type can open with and offers "Always use this
/// app"; `OAIF_ALLOW_REGISTRATION | OAIF_EXEC` enables that registration box and launches the
/// picked app. Modal to `parent`, so the dialog stays above the viewer window.
#[cfg(target_os = "windows")]
pub(crate) fn open_path_with_shell_dialog(
    parent: winapi::shared::windef::HWND,
    path: &Path,
) -> std::io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND as WindowsHwnd, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        SHOpenWithDialog, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
    };

    // The shell needs an initialized apartment on the thread the dialog runs on; already being
    // initialized another way (RPC_E_CHANGED_MODE) is fine: the dialog still runs.
    let mut should_uninitialize = false;
    // SAFETY: `CoInitializeEx` takes no pointers and is called on this thread; `should_uninitialize`
    // records S_OK so the `CoUninitialize` below balances it exactly once.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_ok() {
            should_uninitialize = true;
        } else if hr != RPC_E_CHANGED_MODE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("CoInitializeEx failed before the Open With dialog: {hr:?}"),
            ));
        }
    }

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let info = OPENASINFO {
        pcszFile: PCWSTR(wide_path.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
    };

    // SAFETY: `wide_path` is NUL-terminated and alive for the call; `info` is an initialized stack
    // OPENASINFO pointing at it (OAIF_EXEC may launch the chosen app); `parent` is passed through.
    // Modal: returns once the user picked an app or cancelled.
    let result = unsafe { SHOpenWithDialog(Some(WindowsHwnd(parent as *mut _)), &info) };

    if should_uninitialize {
        // SAFETY: only reached when `should_uninitialize` is true, i.e. this thread's
        // `CoInitializeEx` returned S_OK and COM has not been uninitialized yet.
        unsafe {
            CoUninitialize();
        }
    }

    result.map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("SHOpenWithDialog failed: {e}"),
        )
    })
}

/// File-association groups offered to Windows, mirroring the installer's packager metadata
/// (`[[package.metadata.packager.file-associations]]` in `Cargo.toml`): one ProgId per media
/// kind, with the extension lists taken from the same constants the indexer accepts.
pub(crate) fn file_association_groups() -> [(&'static str, &'static str, &'static [&'static str]); 3]
{
    use crate::image_loader::{
        RAW_IMAGE_EXTENSIONS, SUPPORTED_IMAGE_EXTENSIONS, SUPPORTED_VIDEO_EXTENSIONS,
    };
    [
        (
            "RustImageViewer.Image",
            "Image File",
            SUPPORTED_IMAGE_EXTENSIONS,
        ),
        (
            "RustImageViewer.Video",
            "Video File",
            SUPPORTED_VIDEO_EXTENSIONS,
        ),
        (
            "RustImageViewer.Raw",
            "Camera RAW File",
            RAW_IMAGE_EXTENSIONS,
        ),
    ]
}

/// Registers `exe` with Windows for every supported image, video and camera RAW extension,
/// mirroring the installer's file-associations page (`APP_ASSOCIATE` in
/// `packaging/nsis/installer.nsi`): per-kind ProgIds under `HKCU\Software\Classes` pointing at
/// `exe`, each `.<ext>` defaulting to its ProgId and listed in `OpenWithProgids` (extra to the
/// installer). Returns how many extensions were registered. Writing the per-extension default
/// only offers the app: where a `UserChoice` already names another app, Windows keeps it until
/// the user picks this one in Settings or Open with.
pub(crate) fn register_supported_file_associations(exe: &Path) -> Result<usize, String> {
    #[cfg(target_os = "windows")]
    {
        register_supported_file_associations_windows(exe)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = exe;
        Err("File associations are registered on Windows only".to_string())
    }
}

#[cfg(target_os = "windows")]
fn register_supported_file_associations_windows(exe: &Path) -> Result<usize, String> {
    // `SHChangeNotify` is not bound in winapi 0.3.9's shellapi, so declare it directly
    // (shell32 is already linked for the other shell calls in this module).
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const std::ffi::c_void,
            dw_item2: *const std::ffi::c_void,
        );
    }

    let exe = exe.to_string_lossy();
    let command = format!("\"{exe}\" \"%1\"");
    let icon = format!("\"{exe}\",0");
    let mut count = 0_usize;
    for (progid, description, extensions) in file_association_groups() {
        reg_write_sz(&format!(r"Classes\{progid}"), None, description)?;
        reg_write_sz(&format!(r"Classes\{progid}\DefaultIcon"), None, &icon)?;
        reg_write_sz(&format!(r"Classes\{progid}\shell"), None, "open")?;
        reg_write_sz(
            &format!(r"Classes\{progid}\shell\open"),
            None,
            "Open with Rust Image Viewer",
        )?;
        reg_write_sz(
            &format!(r"Classes\{progid}\shell\open\command"),
            None,
            &command,
        )?;
        for ext in extensions {
            reg_write_sz(&format!(r"Classes\.{ext}"), None, progid)?;
            reg_write_sz(
                &format!(
                    r"Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\OpenWithProgids"
                ),
                Some(progid),
                "",
            )?;
            count += 1;
        }
    }
    // Tell the shell associations changed so Explorer and Open with pick the offer up now,
    // not after the next sign-in. Flag 0 is `SHCNF_IDLIST`.
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    // SAFETY: `SHChangeNotify` with SHCNF_IDLIST ignores both item pointers, and they are null;
    // no memory is owned or retained by the call.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null());
    }
    Ok(count)
}

#[cfg(target_os = "windows")]
fn reg_write_sz(subkey: &str, value: Option<&str>, data: &str) -> Result<(), String> {
    use winapi::shared::minwindef::DWORD;
    use winapi::um::winnt::{KEY_WRITE, REG_SZ};
    use winapi::um::winreg::{RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY_CURRENT_USER};

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // Callers pass the path under `Software\` (`Classes\...` is the writable half of what
    // reads back as `HKEY_CLASSES_ROOT`).
    let full_subkey = format!(r"Software\{subkey}");
    let subkey_w = wide_nul(&full_subkey);
    let mut key = std::ptr::null_mut();
    let mut disposition: DWORD = 0;
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 alive for the call; `key` and `disposition` are
    // valid out-pointers. The opened handle is closed by `RegCloseKey` on every path below.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_WRITE,
            std::ptr::null_mut(),
            &mut key,
            &mut disposition,
        )
    };
    if status != 0 {
        return Err(format!("creating {full_subkey} failed (error {status})"));
    }
    let value_w = value.map(wide_nul);
    let data_w = wide_nul(data);
    // SAFETY: `key` is a live HKCU handle opened above; `value_w`/`data_w` are NUL-terminated
    // UTF-16 buffers alive for the call; the byte count matches `data_w`'s UTF-16 length.
    let status = unsafe {
        RegSetValueExW(
            key,
            value_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            0,
            REG_SZ,
            data_w.as_ptr() as *const u8,
            (data_w.len() * std::mem::size_of::<u16>()) as DWORD,
        )
    };
    // SAFETY: `key` is the handle returned by the successful `RegCreateKeyExW` above and is
    // closed exactly once here (also before returning the `RegSetValueExW` error).
    unsafe {
        RegCloseKey(key);
    }
    if status != 0 {
        return Err(format!("writing {full_subkey} failed (error {status})"));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn sh_open_folder_and_select_item(path: &Path) -> std::io::Result<()> {
    let mut should_uninitialize = false;

    // SAFETY: `CoInitializeEx` takes no pointers and is called on this thread; `should_uninitialize`
    // records S_OK so every `CoUninitialize` below balances it exactly once. RPC_E_CHANGED_MODE
    // (COM already initialized another way) is tolerated: the shell call below still runs.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_ok() {
            should_uninitialize = true;
        } else if hr != RPC_E_CHANGED_MODE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("CoInitializeEx failed before shell selection: {hr:?}"),
            ));
        }
    }

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide_path` is NUL-terminated UTF-16 alive for the call; the returned PIDL is owned
    // by this function and freed exactly once via `ILFree` below (or not at all if null).
    let pidl = unsafe { ILCreateFromPathW(PCWSTR(wide_path.as_ptr())) };
    if pidl.is_null() {
        if should_uninitialize {
            // SAFETY: `should_uninitialize` is true only when this thread's `CoInitializeEx`
            // returned S_OK and it has not been balanced yet.
            unsafe {
                CoUninitialize();
            }
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "ILCreateFromPathW failed: could not create PIDL from path",
        ));
    }

    // SAFETY: `pidl` is a live non-null absolute PIDL from `ILCreateFromPathW`; cidl 0 selects
    // that single item, the `apidl` pointer is not dereferenced (None), and flags is 0.
    let select_result = unsafe { SHOpenFolderAndSelectItems(pidl as *const _, None, 0) };

    // SAFETY: `pidl` is the non-null PIDL from `ILCreateFromPathW` above, not freed yet and not
    // used after this point.
    unsafe {
        ILFree(Some(pidl as *const _));
    }

    if should_uninitialize {
        // SAFETY: `should_uninitialize` means the earlier init returned S_OK and the null-PIDL
        // branch above did not run (it returns early), so this is the single matching uninit.
        unsafe {
            CoUninitialize();
        }
    }

    select_result.map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("SHOpenFolderAndSelectItems failed: {e}"),
        )
    })
}

#[cfg(target_os = "windows")]
pub(crate) fn reveal_path_in_file_explorer(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let resolved_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };

        let is_directory = resolved_path.is_dir();

        let target_dir = if is_directory {
            resolved_path.clone()
        } else {
            resolved_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| resolved_path.clone())
        };

        if !target_dir.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Path does not exist: {}", target_dir.display()),
            ));
        }

        if is_directory {
            return std::process::Command::new("explorer.exe")
                .arg(&target_dir)
                .spawn()
                .map(|_| ());
        }

        match sh_open_folder_and_select_item(&resolved_path) {
            Ok(_) => Ok(()),
            Err(select_err) => std::process::Command::new("explorer.exe")
                .arg(&target_dir)
                .spawn()
                .map(|_| ())
                .map_err(|folder_err| {
                    std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!(
                            "Failed to select file in Explorer: {}; fallback opening folder failed: {}",
                            select_err, folder_err
                        ),
                    )
                }),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let directory = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or(path).to_path_buf()
        };
        std::process::Command::new("open")
            .arg(directory)
            .spawn()
            .map(|_| ())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let directory = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or(path).to_path_buf()
        };
        std::process::Command::new("xdg-open")
            .arg(directory)
            .spawn()
            .map(|_| ())
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn write_shell_file_list_to_clipboard(
    paths: &[PathBuf],
    operation: FileClipboardOperation,
) -> Result<(), String> {
    use clipboard_win::{options::NoClear, raw, Clipboard};

    if paths.is_empty() {
        return Ok(());
    }

    let file_list: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect();
    let Some(preferred_drop_effect_format) = raw::register_format("Preferred DropEffect") else {
        return Err("Failed to register Preferred DropEffect clipboard format".to_string());
    };

    let _clipboard =
        Clipboard::new_attempts(10).map_err(|err| format!("Failed to open clipboard: {err}"))?;
    raw::empty().map_err(|err| format!("Failed to clear clipboard: {err}"))?;
    raw::set_file_list_with(&file_list, NoClear)
        .map_err(|err| format!("Failed to place files on clipboard: {err}"))?;

    let preferred_effect = match operation {
        FileClipboardOperation::Copy => 1u32,
        FileClipboardOperation::Cut => 2u32,
    };
    raw::set_without_clear(
        preferred_drop_effect_format.get(),
        &preferred_effect.to_le_bytes(),
    )
    .map_err(|err| format!("Failed to set clipboard drop effect: {err}"))?;

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn write_shell_file_list_to_clipboard(
    _paths: &[PathBuf],
    _operation: FileClipboardOperation,
) -> Result<(), String> {
    Err("Shell file clipboard operations are only implemented on Windows".to_string())
}

#[cfg(target_os = "windows")]
pub(crate) fn clear_system_clipboard() -> Result<(), String> {
    use clipboard_win::{raw, Clipboard};

    let _clipboard =
        Clipboard::new_attempts(10).map_err(|err| format!("Failed to open clipboard: {err}"))?;
    raw::empty().map_err(|err| format!("Failed to clear clipboard: {err}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn clear_system_clipboard() -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn read_shell_file_list_from_clipboard() -> Result<Vec<PathBuf>, String> {
    use clipboard_win::{raw, Clipboard};

    let _clipboard =
        Clipboard::new_attempts(10).map_err(|err| format!("Failed to open clipboard: {err}"))?;
    let mut file_list: Vec<String> = Vec::new();
    raw::get_file_list(&mut file_list)
        .map_err(|err| format!("Failed to read file list from clipboard: {err}"))?;
    Ok(file_list.into_iter().map(PathBuf::from).collect())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn read_shell_file_list_from_clipboard() -> Result<Vec<PathBuf>, String> {
    Err("Shell file clipboard operations are only implemented on Windows".to_string())
}

#[cfg(target_os = "windows")]
pub(crate) fn read_drop_effect_from_clipboard() -> Result<FileClipboardOperation, String> {
    use clipboard_win::{raw, Clipboard};

    let _clipboard =
        Clipboard::new_attempts(10).map_err(|err| format!("Failed to open clipboard: {err}"))?;
    let Some(preferred_drop_effect_format) = raw::register_format("Preferred DropEffect") else {
        return Err("Failed to register Preferred DropEffect clipboard format".to_string());
    };
    let mut effect_bytes = [0u8; 4];
    raw::get(preferred_drop_effect_format.get(), &mut effect_bytes)
        .map_err(|err| format!("Failed to read drop effect: {err}"))?;
    let effect = u32::from_le_bytes(effect_bytes);
    match effect {
        1 => Ok(FileClipboardOperation::Copy),
        2 => Ok(FileClipboardOperation::Cut),
        _ => Ok(FileClipboardOperation::Copy),
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn read_drop_effect_from_clipboard() -> Result<FileClipboardOperation, String> {
    Ok(FileClipboardOperation::Copy)
}

pub(crate) fn move_paths_to_recycle_bin(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }

    trash::delete_all(paths).map_err(|err| format!("Failed to move file(s) to recycle bin: {err}"))
}

/// The paths among `paths` that are not in the Recycle Bin any more, so an undo can warn about
/// them before the user confirms. An unreadable bin reports nothing rather than every file.
pub(crate) fn recycle_bin_missing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let Ok(items) = trash::os_limited::list() else {
        return Vec::new();
    };

    paths
        .iter()
        .filter(|path| {
            let parent = path
                .parent()
                .map(|parent| parent.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            !items.iter().any(|item| {
                item.original_parent.to_string_lossy().to_lowercase() == parent
                    && item.name.to_string_lossy().to_lowercase() == name
            })
        })
        .cloned()
        .collect()
}

/// Puts deleted files back where they came from, out of the Recycle Bin.
///
/// Returns the paths that are back on disk and one message per path that could not be restored:
/// it has left the Recycle Bin, or the restore itself failed. A missing item is never fatal — the
/// caller reports it and drops the history entry, so the next undo reaches the action before it.
pub(crate) fn restore_paths_from_recycle_bin(paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    if paths.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let items = match trash::os_limited::list() {
        Ok(items) => items,
        Err(err) => {
            let message = format!("Cannot read the Recycle Bin: {err}");
            return (
                Vec::new(),
                paths
                    .iter()
                    .map(|path| format!("{}: {message}", path.display()))
                    .collect(),
            );
        }
    };

    let mut matched = Vec::new();
    let mut restored = Vec::new();
    let mut errors = Vec::new();

    for path in paths {
        let parent = path
            .parent()
            .map(|parent| parent.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        let found = items.iter().find(|item| {
            item.original_parent.to_string_lossy().to_lowercase() == parent
                && item.name.to_string_lossy().to_lowercase() == name
        });
        match found {
            Some(item) => {
                matched.push(item.clone());
                restored.push(path.clone());
            }
            // Deleted again, or the bin was emptied: this one cannot come back.
            None => errors.push(format!(
                "{} is no longer in the Recycle Bin",
                path.display()
            )),
        }
    }

    if !matched.is_empty() {
        if let Err(err) = trash::os_limited::restore_all(matched) {
            let message = format!("Restore from the Recycle Bin failed: {err}");
            for path in restored.drain(..) {
                errors.push(format!("{}: {message}", path.display()));
            }
        }
    }

    (restored, errors)
}

impl ImageViewer {
    pub(crate) fn path_needs_cjk_fonts(path: &Path) -> bool {
        Self::text_needs_cjk_fonts(path.as_os_str().to_string_lossy().as_ref())
    }

    /// Whether the current item's text or its active external subtitle needs the CJK fallback.
    ///
    /// An ASCII-named video with a Japanese sidecar still needs the fonts: the subtitle text is
    /// the reason, not the path.
    pub(crate) fn current_media_needs_cjk_fonts(&self) -> bool {
        let path_needs = self
            .image_list
            .get(self.current_index)
            .is_some_and(|path| Self::path_needs_cjk_fonts(path.as_path()));
        if path_needs {
            return true;
        }
        let solo_needs = self
            .video_player
            .as_ref()
            .is_some_and(|player| player.active_subtitle_needs_cjk_fonts());
        let manga_needs = self
            .manga_focused_video_index
            .and_then(|index| self.manga_video_players.get(&index))
            .is_some_and(|player| player.active_subtitle_needs_cjk_fonts());
        solo_needs || manga_needs
    }

    /// Starts a background load of the CJK fallback fonts.
    fn start_cjk_font_load(&mut self, ctx: &egui::Context) {
        let (tx, rx) = crossbeam_channel::bounded::<Vec<(String, Vec<u8>)>>(1);
        self.pending_windows_cjk_font_load = Some(rx);
        let ctx = ctx.clone();
        crate::async_runtime::spawn_blocking_or_thread("windows-cjk-font-load", move || {
            let _ = tx.send(load_windows_cjk_font_data());
            // The idle viewer runs no frames: wake it so the loaded fonts are installed.
            ctx.request_repaint();
        });
    }

    /// Starts a background load of one subtitle family's system faces.
    fn start_subtitle_font_load(&mut self, ctx: &egui::Context, family: SubtitleFontFamily) {
        let (tx, rx) = crossbeam_channel::bounded::<Option<SubtitleFontData>>(1);
        self.pending_subtitle_font_load = Some((family, rx));
        let ctx = ctx.clone();
        crate::async_runtime::spawn_blocking_or_thread("windows-subtitle-font-load", move || {
            let _ = tx.send(load_windows_subtitle_font_data(family));
            ctx.request_repaint();
        });
    }

    /// Collects a finished CJK load. A failed load is remembered as an empty list, so it is
    /// not retried every frame.
    fn poll_cjk_font_load(&mut self) {
        let Some(rx) = self.pending_windows_cjk_font_load.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(font_data) => {
                self.pending_windows_cjk_font_load = None;
                self.windows_cjk_font_data = Some(
                    font_data
                        .into_iter()
                        .map(|(name, bytes)| (name, Arc::new(egui::FontData::from_owned(bytes))))
                        .collect(),
                );
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.pending_windows_cjk_font_load = None;
                self.windows_cjk_font_data = Some(Vec::new());
            }
        }
    }

    /// Collects a finished subtitle font load, remembering failures too.
    fn poll_subtitle_font_load(&mut self) {
        let Some((family, rx)) = self.pending_subtitle_font_load.as_ref() else {
            return;
        };
        let family = *family;
        match rx.try_recv() {
            Ok(data) => {
                self.pending_subtitle_font_load = None;
                self.subtitle_font_data = Some((family, data));
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.pending_subtitle_font_load = None;
                self.subtitle_font_data = Some((family, None));
            }
        }
    }

    /// Loads the fonts the current media and subtitle style need, then installs the complete
    /// egui font set whenever the result changes.
    ///
    /// This is the one owner of `ctx.set_fonts`: a subtitle font change rebuilds the set with
    /// the CJK fonts still in it, and a late CJK load keeps the chosen subtitle family, so the
    /// two can never overwrite each other.
    pub(crate) fn sync_egui_subtitle_and_cjk_fonts(&mut self, ctx: &egui::Context) {
        self.poll_cjk_font_load();
        self.poll_subtitle_font_load();

        let family = self.config.subtitle_font_family;

        // Include parent directories, not just filename: breadcrumbs and child-folder popups
        // can contain CJK even when the current file name is ASCII.
        if self.current_media_needs_cjk_fonts()
            && self.windows_cjk_font_data.is_none()
            && self.pending_windows_cjk_font_load.is_none()
        {
            self.start_cjk_font_load(ctx);
        }
        if subtitle_font_file_candidates(family).is_some()
            && !self
                .subtitle_font_data
                .as_ref()
                .is_some_and(|(loaded, _)| *loaded == family)
            && !self
                .pending_subtitle_font_load
                .as_ref()
                .is_some_and(|(loading, _)| *loading == family)
        {
            self.start_subtitle_font_load(ctx, family);
        }

        let cjk_count = self.windows_cjk_font_data.as_ref().map_or(0, Vec::len);
        let subtitle_face = self
            .subtitle_font_data
            .as_ref()
            .filter(|(loaded, _)| *loaded == family)
            .and_then(|(_, data)| data.as_ref())
            .is_some();
        let signature = (family, cjk_count, subtitle_face);
        if self.installed_font_set == Some(signature) {
            return;
        }

        let subtitle = self.subtitle_font_data.as_ref().and_then(|(loaded, data)| {
            if *loaded != family {
                return None;
            }
            let data = data.as_ref()?;
            Some((family, data.regular.clone(), data.bold.clone()))
        });
        let fonts = build_font_definitions(
            self.windows_cjk_font_data.as_deref().unwrap_or(&[]),
            subtitle,
        );
        ctx.set_fonts(fonts);
        self.installed_font_set = Some(signature);
        self.needs_repaint = true;
    }

    pub(crate) fn in_floating_mode(&self) -> bool {
        !self.mode().is_fullscreen() && self.mode().is_solo()
    }
}

#[cfg(test)]
mod file_association_tests {
    use super::file_association_groups;
    use crate::image_loader::{
        RAW_IMAGE_EXTENSIONS, SUPPORTED_IMAGE_EXTENSIONS, SUPPORTED_VIDEO_EXTENSIONS,
    };

    /// The offered groups must stay the media kinds the indexer accepts: registering a type
    /// the viewer cannot open (or missing one it can) would silently drift from the formats
    /// table. The registry writes themselves are never exercised here.
    #[test]
    fn association_groups_match_supported_extensions() {
        let groups = file_association_groups();
        assert_eq!(groups[0].2, SUPPORTED_IMAGE_EXTENSIONS);
        assert_eq!(groups[1].2, SUPPORTED_VIDEO_EXTENSIONS);
        assert_eq!(groups[2].2, RAW_IMAGE_EXTENSIONS);
        let total: usize = groups.iter().map(|group| group.2.len()).sum();
        assert_eq!(
            total,
            SUPPORTED_IMAGE_EXTENSIONS.len()
                + SUPPORTED_VIDEO_EXTENSIONS.len()
                + RAW_IMAGE_EXTENSIONS.len()
        );
        let mut progids: Vec<&str> = groups.iter().map(|group| group.0).collect();
        progids.sort_unstable();
        progids.dedup();
        assert_eq!(
            progids.len(),
            groups.len(),
            "ProgIds must be unique per kind"
        );
    }
}
