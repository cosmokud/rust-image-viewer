# Troubleshooting

## Video playback

1. `Failed to create video pipeline` — GStreamer playback plugins were not found. Install the runtime and restart the app.
2. Unstable decode — try `disable_hardware_decode = true`.
3. Hardware decode not being selected — keep `prefer_hardware_decode = true`, enable `enable_d3d12`, and verify GPU drivers.
4. Decode shows unavailable — check GStreamer runtime and GPU drivers, then restart.
5. Stale `PATH` — restart the app after installing GStreamer so the refreshed environment and plugin registry are picked up.
6. Hardware decoder hangs — the app demotes the offending tier automatically and retries with the next one down to software. Restart to reset demotion.
7. `This video's container is nested too deeply to open safely.` — the file is an MP4/MOV whose boxes nest past 64 levels, which overflows the demuxer's own stack. The file is malformed; re-mux it rather than trying another setting.
8. Audio plays but the picture is black, or a 4K clip has no preview — check `%TEMP%\rust-image-viewer\device-loss.log`. Sources larger than 4096 px a side deliberately skip the hardware decoders; see the Images section.

## Config file

1. Delete `config.ini` to regenerate the latest defaults.
2. Legacy config file names (`rust-image-viewer-config.ini`, `setting.ini`) are migrated automatically.
3. Set a shortcut value to empty to disable its default binding.

## Images

1. `Image is too large to decode` — the file exceeds `max_decode_megapixels` (default 256 MP). Raise it in Settings -> Performance -> Decode limits, or in `config.ini`. The slider stops at 1024 MP, but the number box beside it (and the key itself in `config.ini`) accepts more, so `10000` is a valid entry.
2. `Not enough free memory to decode` — the file is above `large_decode_threshold_megapixels` and needs more than half of the currently available RAM. Close something, or raise the threshold so the check stops applying to files that size.
3. Large images load slowly one at a time — that is `parallel_large_decodes = 1`. The setting accepts 1 or 2; 2 is the ceiling, because past that the limit that binds is memory bandwidth rather than the slot count. Raise `large_decode_threshold_megapixels` instead if ordinary photos are being treated as large (the default threshold is 16 MP).
4. An animated GIF, WebP, or APNG inside Long Strip / Masonry shows a spinner longer than expected — tiles only decode as far as the screen reaches and sharpen once motion settles for 600 ms; stop scrolling and the visible tiles refine. If `anim_hover_delay_ms` is raised above `0`, preparation also waits for focus to settle that long first (the spinner covers the wait).
5. A camera RAW file fails to decode at full size (or only its preview shows) — no WIC codec for that format is installed. Install the [**Microsoft Raw Image Extension**](https://apps.microsoft.com/detail/9nctdw2w1bh8?hl=en-US&gl=ID) from the Microsoft Store (or your camera maker's codec) and restart the viewer.

## Cache

1. If metadata seems stale, delete `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb`. Older cache record shapes migrate in place on open; the app rebuilds the file automatically only for a pre-split database or corruption.
2. To cap disk usage, lower `metadata_cache_max_size_mb`.
3. Gallery and Long Strip tiles stay resident until `texture_cache_vram_limit_mb` is exceeded — this is deliberate, and a tile you scroll back to is a redraw rather than a reload. Lower the budget (it applies live) if VRAM is tight; raising it releases nothing until the next eviction.

## Appearance

1. Nothing visibly changes after setting `theme` — the value is `system`, or the key is misspelled. The accepted values are exactly `system`, `light`, `dark`; an invalid value falls back to `system`.
2. The main viewer background stays black in Light theme — that is `background_rgb`, which is independent of the UI theme. Set it to a light triplet if you want a light canvas too; the canvas colour only affects the picture area, not menus, popups, tooltips, or dialogs.
3. A secondary window's title bar does not follow the theme — that attribute is DWM's immersive dark mode (Windows 10 build 18362+ / Windows 11); older systems keep the system title bar.
4. The title-bar update chip costs screen space — turn `check_for_updates` off in Settings -> General -> Updates and the chip and the periodic check both stop.

## Window diagnostics

1. Fullscreen, maximize and cross-monitor transitions can be traced: set `RIV_FS_TRACE=1` and the log lands in `.tmp/fs-trace/state.log` beside the executable; `RIV_ZOOM_TRACE=1` traces the floating zoom stage into `.tmp/zoom-trace/state.log`; `RIV_DIAG=1` (via `env.local`) also logs the native drag-loop summary. The logs hold rectangles, counters and phase names, never file paths or names.
2. A folder jump in Gallery or Masonry shows the `Loading folder...` card after `solo_navigation_loading_delay_ms` (default 500 ms) while a large folder scans on a worker. Back or Esc cancels it and returns to the previous folder; lower the delay if the card feels premature.

## Crash logs

Panic reports are written to `%TEMP%\rust-image-viewer\panic.log`.

A GPU device loss writes `%TEMP%\rust-image-viewer\device-loss.log` instead, with DXGI's own
removal reason (TDR, driver fault, or a refused allocation) and the local/non-local VRAM budget.
That file appears even when diagnostics are off, because the next texture upload through a dead
device would otherwise kill the process with no report. If it names a driver fault on a specific
file, that file's decoder is the culprit rather than the viewer; `--probe-gpu-play <file>`
reproduces the path headlessly and `--probe-gpu <folder>` names the load step that takes the device
down.

## Build issues

1. `pkg-config` errors — `PKG_CONFIG_PATH` is not pointing at GStreamer's `pkgconfig` directory.
2. Linker errors — the GStreamer development package is missing.
3. The build needs MSVC, NASM (assembles the x86 SIMD kernels of `libjpeg-turbo`, which `turbojpeg` links by default) and the GStreamer 64-bit MSVC development package; the CI builds with GStreamer 1.28.9 installed from its Inno setup, which is the version the release binaries ship against.
4. `turbojpeg` (default feature) decodes JPEGs through `libjpeg-turbo`; build with `--no-default-features` to drop it and decode JPEGs through `zune-image` instead.
