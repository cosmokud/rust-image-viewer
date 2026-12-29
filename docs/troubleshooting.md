# Troubleshooting

## Video playback

- **`Failed to create video pipeline`** — GStreamer playback plugins were not found. Install the GStreamer runtime and restart the app.
- **Hardware decoding is not selected** — keep `prefer_hardware_decode = true`, enable `enable_d3d12`, and check GPU drivers. The diagnostics overlay's `DEC` field shows the active path (`HW+D3D12`, `HW`, `SW`, or `AUTO`) and whether hardware decode is available.
- **Unstable decode or driver resets** — set `disable_hardware_decode = true` in the active preset (`presets/<name>.ini`) to force software decoding. A stalled hardware decoder is demoted automatically and retried at the next tier down to software; restart the app to reset demotion.
- **Stale plugins after installing GStreamer** — restart the app so the refreshed `PATH` and plugin paths are picked up. The plugin registry lives at `%LOCALAPPDATA%\rust-image-viewer\gstreamer\registry.x86_64.bin`.
- **`This video's container is nested too deeply to open safely.`** — the file is an MP4/MOV (ISO-BMFF) whose boxes nest past the 64-level guard, which would overflow the demuxer's stack and kill the process. The file is malformed; re-mux it rather than trying another setting.
- **Audio plays but the picture is black, or a 4K clip has no preview** — check `%TEMP%\rust-image-viewer\device-loss.log`. Video sources whose larger side exceeds 4096 px deliberately skip hardware decoding and play in software, and the zero-copy GPU playback path is capped at 4096 px per side. Reproduce headlessly with `--probe-gpu-play <file>` for playback or `--probe-gpu <folder>` to name the load step that lost the device.
- **Exact ASS/SSA styles are not applied** — that needs GStreamer's `assrender` plugin. Without it, or if rendering fails, SRT/VTT and ASS use the app's normal subtitle overlay.

## Presets and configuration

- Settings live in `%APPDATA%\rust-image-viewer\presets\<name>.ini`; runtime state lives in `%APPDATA%\rust-image-viewer\state.ini`. There is no `config.ini` any more. A leftover `config.ini` (or `rust-image-viewer-config.ini` / `setting.ini`) is migrated once on startup: differing values go to `presets/user.ini`, or to a non-clobbering `presets/legacy.ini` / `legacy-N.ini` if `user.ini` already exists, and the legacy file is then removed on a best-effort basis.
- **To get back to default settings:** open the PRESETS panel in Settings and reset the user preset to defaults, create a fresh preset with **Save current as**, or click the built-in `default` preset to switch to it. You can also delete the active user preset; the app falls back to the first remaining user preset or `default.ini`, and a fresh `user.ini` is copied from `default.ini` at the next launch when no user preset exists. The built-in `default.ini` is read-only and regenerated from the embedded template on every start, so editing or deleting it on disk does nothing.
- **Hand edits do not hot-reload:** restart the app or switch presets in Settings after editing a file. Close the app before editing the active preset; otherwise the next Settings change writes the in-memory values back over it.
- Only four keys need a restart: `startup_window_mode`, `single_instance`, `vsync`, and `metadata_cache_max_size_mb`.
- Set a shortcut's value to empty to disable a binding-list default; `none`, `off`, and `disabled` disable single-binding, mark-key, and modifier rows.
- Unknown or duplicate keys produce a warning and are commented out when the preset is repaired; bad values are clamped to their valid range.

## Images and RAW

1. `Image is too large to decode` — the file exceeds `max_decode_megapixels` (default 256 MP). Raise it in Settings → Performance → Decode limits or in the preset file. The Settings slider covers 8–1024 MP, but the number box and the preset key accept any larger value (for example `10000`) as written.
2. `Not enough free memory to decode` — the image is above `large_decode_threshold_megapixels` and needs more than half of the currently available RAM. Close something, raise the threshold, or turn off `decode_memory_guard`.
3. Large images load slowly one at a time — that is `parallel_large_decodes = 1`. The setting accepts 1 or 2; 2 is the ceiling because past that memory bandwidth binds rather than the slot count. Raise `large_decode_threshold_megapixels` instead if ordinary photos are being treated as large (default 16 MP).
4. An animated GIF, WebP, or APNG in Long Strip, Masonry, or Gallery shows a spinner longer than expected — tiles decode only as far as the screen reaches and sharpen once motion settles for 600 ms; stop scrolling and the visible tiles refine. If `anim_hover_delay_ms` is above `0`, preparation also waits for focus to settle that long first (the spinner covers the wait).
5. A camera RAW file fails to decode at full size (or only its preview shows) — no WIC codec for that format is installed. Install the [**Microsoft Raw Image Extension**](https://apps.microsoft.com/detail/9nctdw2w1bh8?hl=en-US&gl=ID) from the Microsoft Store (or your camera maker's codec) and restart the viewer. RAW previews may still appear in grids without it.

## Cache and disk use

1. **Stale metadata** — delete `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb`; the app rebuilds it automatically. It stores dimensions and probe/file facts (type, animation, orientation/crop results), never thumbnails (thumbnails are RAM-only). Older record shapes migrate in place on open.
2. **Cap metadata size** — lower `metadata_cache_max_size_mb` (default 1024 MiB; `0` disables the cap; restart required). Oldest-written records are evicted first.
3. **Folder positions** — `%LOCALAPPDATA%\rust-image-viewer\folder_travel_cache.redb` (64 MiB default cap) remembers Long Strip and Masonry folder positions; deleting it only forgets those positions.
4. **GStreamer registry** — `%LOCALAPPDATA%\rust-image-viewer\gstreamer\registry.x86_64.bin`.
5. **VRAM pressure** — Gallery and Long Strip tiles stay resident until `texture_cache_vram_limit_mb` (default 1024 MiB) is exceeded. Visible tiles are never evicted, and lowering the budget applies live; raising it releases nothing until the next eviction.

## Appearance

1. **Nothing changes after setting `theme`** — accepted values are exactly `system`, `light`, and `dark`; an invalid value falls back to `system`. `system` follows the Windows app-mode setting.
2. **Viewer background stays black in Light theme** — that is `background_rgb`, independent of the UI theme. It affects the picture area only, not menus, popups, tooltips, or dialogs.
3. **A secondary window's title bar does not follow the theme** — that relies on DWM immersive dark mode (Windows 10 build 18362+ / Windows 11); older systems keep the system title bar.
4. **The update chip takes title-bar space** — turn `check_for_updates` off in Settings → General → Updates; the chip and the periodic checks both stop.

## Loading and navigation

1. **Folder jump card** — a folder jump in Gallery or Masonry shows the `Loading folder...` card after `solo_navigation_loading_delay_ms` (default 500 ms) while a large folder scans on a worker. Back or Esc cancels the jump and returns to the previous folder; lower the delay if the card feels premature.
2. **Navigation overlay in Floating/Solo** — the same delay controls the loading overlay for next/previous navigation; `solo_navigation_loading_overlay_opacity` (default 33) tunes how dark its scrim and pill are.
3. **Tiles refine after scrolling** — Long Strip, Masonry, and Gallery wait for 600 ms of settled motion before sharpening tiles (see Images item 4).

## Crash logs and device loss

- **Panic reports** — `%TEMP%\rust-image-viewer\panic.log`, overwritten on each panic. Contains timestamp, thread name, source location, payload, and backtrace.
- **GPU device loss** — `%TEMP%\rust-image-viewer\device-loss.log`, written on GPU device loss even with diagnostics off. The line carries DXGI's removal reason (hung/TDR, driver fault, reset, or a refused allocation) and the local/non-local VRAM usage and budget. The viewer then exits in an orderly way instead of crashing on the next upload.
- If the device-loss line names a driver fault on a specific file, that file's decoder is the likely culprit rather than the viewer: `--probe-gpu-play <file>` reproduces the playback path headlessly and `--probe-gpu <folder>` names the load step that takes the device down.
- For the FPS overlay, `RIV_DIAG` logs, `RIV_FS_TRACE` / `RIV_ZOOM_TRACE` traces, and probe flags, see [diagnostics.md](diagnostics.md).

## Build issues

1. **`pkg-config` errors** — `PKG_CONFIG_PATH` is not pointing at GStreamer's `pkgconfig` folder. For example:
   ```powershell
   $env:PKG_CONFIG_PATH = "C:\Program Files\gstreamer\1.0\msvc_x86_64\lib\pkgconfig"
   ```
2. **Linker errors** — the GStreamer development package is missing. The build needs MSVC and the 64-bit MSVC GStreamer runtime and development packages. CI builds with GStreamer 1.28.9, the version the release binaries ship against.
3. **Optional features** — `--features turbojpeg` adds the libjpeg-turbo JPEG decoder; it is off by default and JPEGs otherwise decode through `zune-image`. `--features mimalloc-allocator` switches the allocator to mimalloc; it is also off by default.
