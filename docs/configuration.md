# Configuration

Settings live in plain `.ini` preset files under:

```text
%APPDATA%\rust-image-viewer\presets\<name>.ini
```

Runtime state lives beside the `presets` folder in `%APPDATA%\rust-image-viewer\state.ini`. Preset files are not watched: restart the app or switch presets after editing one by hand. Edits made in Settings save to the active preset as you go (a slider drag writes when released), and in Settings every key except the four restart-only ones applies live.

## Presets and files

- `presets/default.ini` — built-in preset. Read-only and regenerated from the copy embedded in the executable at every start, so edits or a deletion on disk are overwritten.
- `presets/user.ini` — working preset. Created as a copy of `default.ini` on first launch (when no user preset exists) and activated. Presets can be created, renamed, deleted, and reset in Settings.
- `state.ini` — runtime state outside any preset: `active_preset`, `muted_state`, `volume_state`, `show_breadcrumb_bar`, and `last_update_check_unix`.
- Deleting the active preset falls back to the first remaining user preset, otherwise `default`. If no user preset exists at the next launch, a fresh `user.ini` is copied from `default.ini`.
- **Legacy migration:** `config.ini`, `rust-image-viewer-config.ini`, and `setting.ini` are one-shot migration inputs only. A legacy file in `%APPDATA%\rust-image-viewer` (or beside the executable only while `presets/user.ini` and `state.ini` are both absent) is read once and removed on a best-effort basis:
  - With no `presets/user.ini`, values that differ from defaults are written to `presets/user.ini` and it becomes active; values equal to defaults write no preset.
  - With an existing `user.ini`, differing values are saved to a non-clobbering `presets/legacy.ini` (then `legacy-2.ini`, `legacy-3.ini`, …) instead of touching `user.ini`.
  - An existing `user.ini` and existing `state.ini` values are never overwritten.
- Close the app before hand-editing the active preset; otherwise the next Settings change writes the in-memory values back over it.

A preset uses five sections: `[Settings]`, `[Image]`, `[Video]`, `[Performance]`, and `[Shortcuts]`. Keys are matched by name, so the section headers are organizational only. Unknown or duplicate keys produce a warning and are commented out when the file is repaired; out-of-range values are clamped. Shortcut rows are covered in [shortcuts.md](shortcuts.md).

## Restart-only keys and slider values

Only four keys need a restart: `startup_window_mode`, `single_instance`, `vsync`, and `metadata_cache_max_size_mb`. Everything else applies live.

`max_decode_megapixels` and `large_decode_threshold_megapixels` are slider-only integers: the Settings slider range is a convenience. Typing into the number box or editing the preset accepts any larger value as written (values below `1` clamp to `1`).

A short example:

```ini
[Settings]
theme = dark
background_rgb = 18, 18, 18
zoom_step = 1.05
check_for_updates = false

[Video]
loop = false
subtitle_bg_opacity = 0
```

## Window and fullscreen

- `startup_window_mode` (default `floating`): Window mode at launch: `floating` or `fullscreen`. **Restart required.**
- `single_instance` (default `true`): Reuse the existing viewer window when opening new files; when `false`, each file opens in its own window. **Restart required.**
- `window_title_show_full_path` (default `auto`): Native window title: `auto` shows the filename in floating and the full path in fullscreen, Long Strip, Masonry, and Gallery; `true` always shows the full path; `false` shows only the filename.
- `floating_mode_remember_position` (default `true`): Keep the floating window's position when navigating between files, and cap its size at the first opened file or the last manual resize.
- `resize_border_size` (default `6`): Floating-window edge resize hit area in pixels (2–20).
- `fullscreen_mode` (default `borderless`): `borderless` covers the whole display including the taskbar; `windowed` fills the work area above a non-auto-hide taskbar.
- `fullscreen_reset_fit_on_mode_switch` (default `true`): Reset to centered fit when switching between floating and fullscreen.
- `manga_long_strip_reset_fit_on_fullscreen_exit` (default `true`): Reset Long Strip zoom and scroll to the fitted strip view when returning from solo fullscreen.
- `fullscreen_remember_view_state_in_ram` (default `true`): Remember each item's zoom and pan in RAM and restore it when revisiting that item during the same fullscreen session.
- `fullscreen_native_window_transition` (default `true`): Use the native Windows maximize/restore animation for fullscreen transitions instead of an instant snap.
- `maximize_to_borderless_fullscreen` (default `true`): The maximize button and center right-click enter borderless fullscreen instead of a maximized floating window.
- `vsync` (default `true`): Synchronize swapchain presentation with the monitor refresh rate to reduce tearing. **Restart required.**

## Hiding, overlays, and colors

- `controls_hide_delay` (default `0.5`): Seconds before the title bar and controls hide after the pointer leaves (0.1–10.0).
- `bottom_overlay_hide_delay` (default `0.5`): Seconds before bottom overlays (video controls, Long Strip toggle, zoom HUD) hide (0.1–10.0).
- `cursor_idle_hide_delay` (default `3`): Idle seconds before the cursor hides (0–60; `0` disables auto-hide). Visible UI surfaces keep the cursor shown.
- `double_click_grace_period` (default `0.5`): Maximum seconds between clicks for double-click detection (0.1–1.2). Uses a 12 px click radius.
- `background_rgb` (default `0, 0, 0`): Viewer canvas background color as an RGB triplet (`r, g, b`, 0–255). Affects the picture area only; menus, popups, tooltips, and dialogs keep their theme surfaces.
- `marked_file_border_rgb` (default `94, 214, 255`): Border color for marked item outlines and the MARKED badge as an RGB triplet.
- `theme` (default `system`): `system` follows Windows light/dark mode; `light` or `dark` pins that theme immediately. Applies to the viewer chrome, title bar, breadcrumbs, media bars, Settings, Stash, and dialogs; secondary window title bars follow through DWM immersive dark mode.
- `show_loading_spinners` (default `true`): Animate a loading spinner on Long Strip, Masonry, and Gallery tiles that wait more than 300 ms for their texture.
- `solo_navigation_loading_delay_ms` (default `500`): Milliseconds before the loading overlay appears for next/previous navigation or a folder jump (0–5000; `0` shows it immediately). The previous image, video, or folder stays visible until then; a folder jump shows a cancellable card (Back or Esc) and returns to the previous folder.
- `solo_navigation_loading_overlay_opacity` (default `33`): Opacity in percent (0–100) of the navigation loading overlay's dim scrim and pill. The spinner and loading text stay opaque so they remain readable.

## Zoom, rotation, and scrolling

- `zoom_animation_speed` (default `20`): Floating-mode zoom animation spring speed (0–60); `0` snaps instantly. Scroll zoom uses its own fixed spring.
- `zoom_step` (default `1.02`): Scroll-wheel zoom multiplier per notch (1.01–2.0). Floating applies `zoom_step ^ 13` per notch to match fullscreen.
- `max_zoom_percent` (default `1000`): Maximum zoom level in percent (10–100000; 100% is 1.0x). Caps scroll-wheel zoom and the Long Strip zoom bar.
- `precise_rotation_step_degrees` (default `2`): Degrees added or removed per precise rotation input (0.1–45.0).
- `ctrl_scroll_up_pan_speed_px_per_step` (default `20`): Upward pan distance per `Ctrl+scroll_up` step in pixels (0.1–1000.0).
- `ctrl_scroll_down_pan_speed_px_per_step` (default `20`): Downward pan distance per `Ctrl+scroll_down` step in pixels (0.1–1000.0).
- `shift_scroll_up_pan_speed_px_per_step` (default `20`): Horizontal pan speed for `Shift+scroll_up`, normalized to viewport width (0.1–1000.0; `20` moves 8% of the viewport width per step).
- `shift_scroll_down_pan_speed_px_per_step` (default `20`): Horizontal pan speed for `Shift+scroll_down` on the same scale.
- `scroll_vertical_power` (default `1`): Multiplier applied to every vertical wheel notch before wheel actions read it (0.1–10.0).
- `scroll_horizontal_power` (default `1`): Multiplier applied to every horizontal wheel notch before wheel actions read it (0.1–10.0).
- `scroll_vertical_max_steps_per_event` (default `6`): Per-event cap on normalized vertical wheel steps (1–25).
- `scroll_horizontal_max_steps_per_event` (default `6`): Per-event cap on normalized horizontal wheel steps (1–25).
- `scroll_vertical_points_per_tick` (default `50`): Trackpad point delta that counts as one vertical wheel tick (10–200); lower scrolls faster.
- `scroll_horizontal_points_per_tick` (default `50`): Trackpad point delta that counts as one horizontal wheel tick (10–200).
- `invert_vertical_scroll` (default `false`): Treat physical scroll up as scroll down and vice versa inside the app only.
- `invert_horizontal_scroll` (default `false`): Treat physical scroll left as scroll right and vice versa inside the app only.

## Long Strip and Masonry

- `manga_drag_pan_speed` (default `1`): Drag-pan speed multiplier in Long Strip and Masonry (0.1–20.0; `1` is 1:1 pointer movement).
- `manga_wheel_impulse_per_step` (default `2400`): Wheel momentum injected per normalized wheel step, in pixels per second (50–20000); higher travels further per flick.
- `manga_wheel_decay_rate` (default `11`): Exponential decay rate for free wheel momentum, in reciprocal seconds (0.5–40.0); lower glides longer.
- `manga_wheel_max_velocity` (default `9000`): Maximum accumulated wheel momentum cap, in pixels per second (200–30000).
- `manga_wheel_edge_spring_hz` (default `4.5`): Critically damped edge spring frequency for wheel overscroll return, in hertz (0.5–20.0).
- `manga_inertial_friction` (default `0.33`): Inertial damping factor for keyboard, page, and autoscroll movement (0.01–0.5).
- `manga_arrow_scroll_speed` (default `140`): Arrow-key pan distance in Long Strip and Masonry, in pixels per press (1–5000).
- `masonry_items_per_row` (default `5`): Columns per row in Masonry (2–100; capped by `masonry_items_per_row_max`).
- `masonry_items_per_row_max` (default `10`): Upper limit for `masonry_items_per_row` (2–100); lowering it pulls the current column count down to match.
- `masonry_metadata_ram_cache_limit_mb` (default `2048`): RAM budget in MiB for per-folder Masonry metadata preload snapshots (1–1048576).
- `manga_virtualization_backend` (default `rtree`): Spatial index for Long Strip visibility queries: `auto` (linear for small folders, R-tree for large), `linear`, or `rtree`.
- `manga_play_button_opacity` (default `33`): Opacity in percent (0–100) of the white play button over video and animated-image placeholders in Long Strip, Masonry, and Gallery tiles; `0` hides the glyph and `100` is fully opaque.

## Autoscroll

- `manga_autoscroll_dead_zone_px` (default `14`): Radius around the autoscroll anchor where scrolling does not move, in pixels (0–400).
- `manga_autoscroll_base_speed_multiplier` (default `5`): Base speed multiplier applied to arrow scroll speed (0.05–20.0).
- `manga_autoscroll_min_speed_multiplier` (default `0.6`): Minimum speed multiplier applied near the dead zone (0–20.0).
- `manga_autoscroll_max_speed_multiplier` (default `14`): Maximum speed multiplier applied at the screen edge (0.05–100.0).
- `manga_autoscroll_curve_power` (default `2`): Acceleration curve exponent from anchor to edge (0.5–6.0; `1` is linear, `2` is gentler near the center, `3+` ramps up faster at the edge).
- `manga_autoscroll_min_speed_px_per_sec` (default `80`): Absolute minimum autoscroll speed in pixels per second (0–20000), applied after the multipliers.
- `manga_autoscroll_max_speed_px_per_sec` (default `14000`): Absolute maximum autoscroll speed in pixels per second (1–50000), applied after the multipliers.
- `manga_autoscroll_horizontal_speed_multiplier` (default `1`): Horizontal-axis autoscroll speed multiplier (0.05–10.0).
- `manga_autoscroll_vertical_speed_multiplier` (default `1`): Vertical-axis autoscroll speed multiplier (0.05–10.0).
- `manga_autoscroll_circle_fill_alpha` (default `50`): Opacity of the anchor circle fill (0–255; `0` transparent, `255` opaque).
- `manga_autoscroll_arrow_rgb` (default `140, 190, 255`): Color of the autoscroll direction arrow as an RGB triplet.
- `manga_autoscroll_arrow_alpha` (default `50`): Opacity of the autoscroll direction arrow (0–255).

## Files, clipboard, and updates

- `confirm_delete_to_recycle_bin` (default `true`): Ask for confirmation before Delete sends files to the Recycle Bin.
- `auto_unmark_after_paste` (default `true`): Clear the marked selection after a successful paste.
- `copy_path_separator` (default `forward_slash`): Separator written by the title-bar and breadcrumb `Copy Path` rows: `forward_slash` (`Photos/Trips/photo.jpg`) or `native` (as Windows prints it).
- `check_for_updates` (default `true`): Check GitHub for a newer release at launch and every `update_check_interval_hours`. A found update only adds a chip beside the title-bar buttons; nothing is downloaded or installed until the chip is clicked.
- `update_check_interval_hours` (default `6`): Hours between automatic update checks (1–720, up to 30 days). The last check's Unix time is stored in `state.ini` (`last_update_check_unix`), so relaunching inside the interval sends no request; **Check now** in Settings → General → Updates asks immediately.

## Image metadata

- `metadata_exif` (default `true`): Read technical EXIF tags and apply orientation, rotation, and flip in every viewing mode; turning it off skips EXIF probing entirely.
- `metadata_iptc` (default `false`): Read IPTC editorial tags (copyright, headline, caption, credit, keywords); these describe the picture and never change how it is drawn.
- `metadata_xmp` (default `false`): Master switch for the two XMP rows below; both stay disabled while XMP is off.
- `metadata_xmp_orientation` (default `false`): Apply XMP orientation (`tiff:Orientation` / `crs:Orientation`) when XMP is enabled.
- `metadata_xmp_adjustments` (default `false`): Apply best-effort Camera Raw/Lightroom `crs:*` crop and tonal adjustments (exposure, contrast, highlights, shadows, whites, blacks, saturation, vibrance) when XMP is enabled.
- `metadata_c2pa` (default `false`): Read C2PA Content Credentials claims (signer, edit history, AI declarations); nothing is verified.
- `metadata_icc` (default `false`): Transform an embedded ICC profile to sRGB for display, so wide-gamut files (Display P3, Adobe RGB, ProPhoto) are not washed out.
- `metadata_makernotes` (default `false`): Parse the proprietary MakerNotes block and use its orientation as a fallback when EXIF has none.

## Video

- `muted_by_default` (default `remember`): `true` always starts muted, `false` always starts unmuted, `remember` restores the last session's mute state.
- `default_volume` (default `remember`): `remember` restores the last volume, or a number from `0.0` to `1.0` (up to 2 decimal places) fixes the initial volume.
- `loop` (default `true`): Loop videos at end-of-stream.
- `seek_policy` (default `adaptive`): `adaptive` uses fast keyframe seeks while dragging and frame-accurate seeks on release; `accurate` always seeks to the exact frame; `keyframe` always seeks to the nearest keyframe.
- `prefer_hardware_decode` (default `true`): Prefer GPU hardware decoders on Windows when available.
- `disable_hardware_decode` (default `false`): Force CPU software decoding; overrides `prefer_hardware_decode`.
- `videos_only_navigation` (default `true`): Next/previous controls and PageUp/PageDown during video, GIF, or animated WebP playback jump only between video and animated files instead of all files.
- `priority_previous_file_binding` (default `pageup`): Shortcut for the previous file while a solo video is playing, overriding normal bindings; `none` disables it.
- `priority_next_file_binding` (default `pagedown`): Shortcut for the next file while a solo video is playing; `none` disables it.
- `priority_play_pause_binding` (default `space`): Shortcut for play/pause while a solo video or animated image is open, overriding file marking; `none` disables it.
- `video_alpha_opaque_fallback` (default `true`): Decode VP8/VP9 WebM alpha videos as opaque when the alpha decoder fails instead of failing to load.

### Subtitles

- `subtitle_font_family` (default `default`): `default` (built-in face), `sans_serif` (Segoe UI), `clean_sans` (Arial), `wide_sans` (Verdana), `serif` (Georgia), or `monospace` (Hack). System faces load lazily from the Windows fonts folder; a missing file falls back to `default`.
- `subtitle_font_size_percent` (default `100`): Text size as a percent of the automatic size (50–250); `100` is exactly the original size.
- `subtitle_text_color` (default `255, 255, 255`): Text color as an RGB triplet.
- `subtitle_text_opacity` (default `100`): Text opacity in percent (10–100).
- `subtitle_bold` (default `false`): Draw all text bold, in addition to bold runs the subtitle file marks.
- `subtitle_italic` (default `false`): Draw all text italic, in addition to the file's italic runs.
- `subtitle_underline` (default `false`): Underline all text, in addition to the file's underlined runs.
- `subtitle_text_edge` (default `none`): `none`, `shadow` (soft drop shadow), or `outline` (thin stroke in all directions, best with a low background opacity).
- `subtitle_bg_color` (default `0, 0, 0`): Pill background color as an RGB triplet.
- `subtitle_bg_opacity` (default `71`): Pill opacity in percent (0–100). `0` draws no pill and no pill shadow, so text floats over the video.
- `subtitle_bottom_margin_percent` (default `3`): Gap between the bottom subtitle block and the video edge, as a percent of video height (0–20).
- `subtitle_exact_ass` (default `true`): Render ASS/SSA subtitles with libass (GStreamer's `assrender`) so their styles, positioning, and karaoke are exact. Needs the `assrender` plugin; SRT/VTT and any failed render keep the normal overlay.

## Performance and decoding

- `show_fps` (default `false`): Show the diagnostics overlay in the top-right corner.
- `show_fps_update_interval_ms` (default `500`): Diagnostics overlay refresh cadence in milliseconds (50–10000).
- `use_hardware_acceleration` (default `true`): Master switch for GPU hardware-accelerated paths; turn off to prefer CPU software paths.
- `enable_d3d12` (default `true`): Prefer GStreamer D3D12 video decoders (falls back to D3D11 or software). Does not change the GUI renderer.
- `max_decode_megapixels` (default `256`): Largest still image the decoder opens, in decimal megapixels (`width × height / 1,000,000`). Larger files show a "too large to decode" placeholder. The 8–1024 Settings slider is convenience only: type in the number box or edit the preset to use any larger value as written (values below `1` clamp to `1`). The RAM guard still applies.
- `large_decode_threshold_megapixels` (default `16`): Images above this size count as large: they take the limited decode slots below and are checked against free RAM. The 8–256 Settings slider is convenience only.
- `parallel_large_decodes` (default `1`): How many images above the large threshold may decode at once (1–2).
- `decode_memory_guard` (default `true`): Refuse a decode that needs more than half of the RAM Windows reports as available, instead of thrashing the pagefile.
- `texture_cache_vram_limit_mb` (default `1024`): GPU memory budget in MiB kept resident by the Gallery and Long Strip texture cache (64–8192). Off-screen tiles are evicted least-recently-used only after the limit is exceeded; visible tiles are never evicted, and decoded tiled-page pixels count toward it.
- `metadata_cache_max_size_mb` (default `1024`): Disk cap in MiB for `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb` (0–1048576; `0` disables the cap). Oldest-written records are evicted first. **Restart required.**
- `anim_hover_delay_ms` (default `0`): Milliseconds to wait after an animated tile (GIF/WebP/APNG) becomes hovered or centered before preparation starts; `0` is instant. Higher values debounce scrolling so tiles you merely pass over never decode.

## Quality and filters

- `downscale_filter` (default `lanczos3`): CPU resampling filter for shrinking static images (solo stills, thumbnails, strip/page decodes before upload): `nearest`, `triangle`, `catmullrom`, `gaussian`, or `lanczos3`.
- `gif_resize_filter` (default `triangle`): CPU resampling filter for animated GIF/WebP/APNG frames; same values as `downscale_filter`.
- `texture_filter_static` (default `linear`): GPU texture filtering for static images: `nearest` or `linear`.
- `texture_filter_animated` (default `linear`): GPU texture filtering for GIF, animated WebP, and APNG.
- `texture_filter_video` (default `linear`): GPU texture filtering for video frames.
- `manga_mipmap_static` (default `true`): Generate GPU mipmaps for static-image textures in Long Strip and Masonry.
- `manga_mipmap_video_thumbnails` (default `true`): Generate GPU mipmaps for first-frame video thumbnails in Long Strip and Masonry; does not affect live playback textures.
- `manga_mipmap_min_side` (default `128`): Minimum texture side in pixels before mipmaps are generated (1–4096).

## Value formats

- Booleans accept `true`/`false` (also `1`/`0`, `yes`/`no`, `on`/`off`).
- RGB colors are three comma-separated integers from `0` to `255`, for example `94, 214, 255`.
- Enum values are listed with each key above. An invalid value falls back to the key's default on load.
- `default_volume` accepts `remember` or a number from `0.0` to `1.0`.

## Shortcuts

The 84 `[Shortcuts]` bindings, their defaults, and how to capture or customize them are documented in [shortcuts.md](shortcuts.md).
