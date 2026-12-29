# Privacy Policy for Rust Image Viewer

**In short:** this app collects nothing and sends nothing about you. It has no accounts, no telemetry, no analytics, no crash uploads, and no ads. The only network requests it makes go to GitHub to check for a newer release, and the installer is downloaded only when you click Install. Everything else it reads stays on your PC. Everything it keeps is listed below.

## What the app reads, and why

To show and navigate your media, the app reads what it needs from your disk, locally:

- **Media files:** images, animated images, camera RAW files, videos, and subtitle sidecars in the folder you open are read and decoded on your PC. Video is decoded by the local GStreamer runtime from a local `file://` URI.
- **Folder listings:** the opened folder is scanned to build the media list and find neighbouring files.
- **Metadata:** image and video dimensions, EXIF/XMP orientation and crop, animation flags, file size, and modification time are read to lay out tiles and the metadata viewer.
- **Settings and presets:** your preference files (`presets\<name>.ini`, `state.ini`) and your Stash and window-geometry files are read at startup.
- **Diagnostics switches:** optional `RIV_*` values are read from the process environment or an `env.local` file beside the executable (or in the working directory).

## What the app does not do

- No telemetry, analytics, crash upload, usage reporting, accounts, or ads.
- No remote media loading: videos are played from local `file://` URIs only.
- No image or thumbnail bytes are written to disk. Decoded frames and thumbnails stay in RAM and are dropped on exit.
- Nothing about the files you view is sent anywhere, with or without the update check.

## Updates

The only network code is in `src/updater.rs`, using WinHTTP over HTTPS to `github.com`:

- **Check:** when `check_for_updates = true` (the default), the app fetches `https://github.com/cosmokud/rust-image-viewer/releases/latest/download/version.txt` at launch and at most once per `update_check_interval_hours` (default 6 hours; the last-check timestamp lives in `state.ini`). A found update only adds a chip to the title bar.
- **Install:** only when you click Install, it downloads the matching installer (`rust-image-viewer_<ver>_x64-setup<suffix>.exe`) to `%TEMP%\rust-image-viewer\rust-image-viewer-setup.exe` and runs it. The download must match the promised `Content-Length` when the server sends one, be at least 256 KiB, and start with the `MZ` executable header. There is no Authenticode signature check; trust rests on the HTTPS connection.
- **Release page:** choosing to open the release page launches `https://github.com/cosmokud/rust-image-viewer/releases/latest` in your browser.

## What is stored on your PC

| Location | What it holds | How to clear it |
| --- | --- | --- |
| `%APPDATA%\rust-image-viewer\presets\<name>.ini` | Your settings and shortcuts, one file per preset. `default.ini` is built in and regenerated from the app; `user.ini` is created as a copy of it. | Edit or delete a user preset in Settings or on disk. Deleting the active preset falls back to another preset; a deleted built-in `default.ini` is recreated. |
| `%APPDATA%\rust-image-viewer\state.ini` | Runtime state only: active preset name, muted/volume memory, breadcrumb visibility, last update-check timestamp. No file contents. | Delete it; a fresh one is written on the next change. |
| `%APPDATA%\rust-image-viewer\stash.tsv`, `stash_window.tsv`, `settings_window.tsv` | Your Stash list (file paths plus captured size, dimensions, kind, and modification time — files stay where they are) and remembered window geometry. | Delete the file, or empty the Stash and close the windows. |
| `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb` | Cached dimensions and metadata keyed by full lower-cased path, no image bytes. Capped at 1024 MiB by default (`metadata_cache_max_size_mb`). | Delete the file to clear it; a new cache is built as you browse. |
| `%LOCALAPPDATA%\rust-image-viewer\folder_travel_cache.redb` | Remembered scroll position per folder and layout, capped at 64 MiB. | Delete the file. |
| `%LOCALAPPDATA%\rust-image-viewer\gstreamer\registry.x86_64.bin` | GStreamer's plugin registry cache. | Delete the folder; it is rebuilt on the next video load. |
| `%TEMP%\rust-image-viewer\panic.log` | Written when the app panics: thread, source location, message, and backtrace. Overwritten on the next panic. | Delete the file. |
| `%TEMP%\rust-image-viewer\device-loss.log` | Written when the GPU device is lost; holds the wgpu error message. | Delete the file. |
| `%TEMP%\rust-image-viewer\diag-<pid>-<ts>.log` | Diagnostics logs, only when `RIV_DIAG=1` or `RIV_MANGA_TRACE=1`. Capped at 32 MiB, keeps the 3 newest. Can include file names and paths. | Delete the folder, or run without those switches. |
| `%TEMP%\rust-image-viewer\rust-image-viewer-setup.exe` | The update installer, only after you click Install on an update. | Delete the file; it is replaced on the next update download. |
| `<exe dir>\.tmp\fs-trace\state.log`, `.tmp\zoom-trace\state.log` | Transition and zoom traces, only when process env `RIV_FS_TRACE=1` or `RIV_ZOOM_TRACE=1` is set. | Delete `.tmp`, or run without those variables. |
| `HKCU\Software\Classes\RustImageViewer.*` and per-extension entries | ProgIDs and Open-with entries for supported image, video, and RAW files. Written only when you click Set as default app or check the installer's file-associations option; never overrides an existing `UserChoice`. | Pick another default app in Windows Settings, or remove the entries. |
| `<exe dir>\env.local` | Optional file you create yourself with `RIV_*` diagnostics switches; the app only reads it. | Delete the file. |
| RAM only (never written to disk) | Decoded image frames and thumbnails, the 64-entry undo history, folder lists, and other active state. | Quit the app. |

A legacy `config.ini` (or older `rust-image-viewer-config.ini` / `setting.ini`) left by an old version is migrated once into `presets\user.ini` — or a new `presets\legacy*.ini` if `user.ini` already exists, and only when its values differ from the defaults — and then removed.

## OS access, in plain terms

- **Registry `PATH` read:** at startup the app reads `HKCU\Environment\Path` and the machine `Path` under `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, and merges them into its own process `PATH` in memory so GStreamer DLLs and plugins resolve even when launched with a stale environment.
- **File associations:** `HKCU\Software\Classes` and OpenWithProgids entries are written only when you click "Set as default app" in Settings or tick the file-associations option in the installer. Windows keeps any existing `UserChoice` until you pick the app yourself.
- **Keyboard hook (`WH_KEYBOARD_LL`):** a low-level keyboard hook watches for `Win+Left`, `Win+Right`, and `Win+Up` and swallows them only while one of this app's windows is the foreground window (checked by process ID). It also records physical numpad key presses so shortcuts can tell numpad keys apart from the main keyboard. Every other key is passed through; `Win+Down` and `Win+Shift+Arrow` are left to Windows, and the hook is removed when the app exits.
- **Window subclassing:** the app subclasses its own window procedure to handle borderless scale/DPI changes and to keep the shell's `Win+Arrow` snapping from fighting the app's own chords.
- **Single instance:** only when launched with a file argument, it takes the `Global\RustImageViewer_SingleInstance_A7F3B2C1` mutex and a local named-pipe socket so a second launch can pass `OPEN:<path>` or `WAKE` to the running window. The message carries only a file path, and the socket accepts messages from the same user.
- **Clipboard:** reads and writes the Windows shell file list (`CF_HDROP` plus `Preferred DropEffect`) only when you copy, cut, or paste files in the app. "Copy Summary" in the metadata viewer writes plain text to the clipboard when you click it. The app never reads the clipboard in the background.
- **Recycle Bin:** deleting files moves them to the Recycle Bin through Windows, and Undo restores them from it. The undo history holds up to 64 entries in RAM only.
- **External programs:** only when you ask — Open with default app or Reveal in Explorer starts Windows Explorer or your default handler; the downloaded update installer runs when you click Install; and GStreamer may start its own plugin scanner helper process.

## Third parties on your machine

GStreamer (the bundled 1.28.9 MSVC runtime beside the app, or your own install) decodes video and scans its plugins locally; its own license and terms apply. GitHub is the only network service the app talks to, for the update check and download and for opening the release page in your browser when you ask. No file you viewed, and nothing about it, is part of any request.

## If you report a bug

Issue reports, screenshots, sample files, and diagnostics logs you post on GitHub are public and voluntary. File paths and names can appear in diagnostics logs, the metadata viewer, and crash reports, so remove private data first. For security vulnerabilities, see [SECURITY.md](SECURITY.md) and report privately; do not file them as a public issue. See [docs/diagnostics.md](docs/diagnostics.md) for what each log contains.

## Contact

Questions about this policy: open an issue at https://github.com/cosmokud/rust-image-viewer/issues. For security reports, use [SECURITY.md](SECURITY.md).
