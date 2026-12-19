# Configuration

The settings live in the preset file `%APPDATA%\rust-image-viewer\presets\<name>.ini` on Windows (`presets\user.ini` is created from the built-in `default.ini` and activated on first launch); runtime state (`[State]`, the active preset name, mute/volume memory, breadcrumb visibility, and last update check timestamp) lives in `state.ini` beside it. Delete a preset to fall back to another user preset or `default.ini`. A legacy `config.ini` in the config directory (or beside the exe on a fresh install before `presets\user.ini` and `state.ini` exist) is migrated once into `presets\user.ini` (or `presets\legacy.ini` if `user.ini` already exists, without overwriting an existing `state.ini`) and then removed on a best-effort basis.

## General

| Key                                             | Default    | Meaning                                                                                            |
| ----------------------------------------------- | ---------- | -------------------------------------------------------------------------------------------------- |
| `controls_hide_delay`                           | `0.5`      | Seconds before the title bar / controls hide.                                                      |
| `bottom_overlay_hide_delay`                     | `0.5`      | Seconds before bottom overlays (video controls, mode buttons, zoom HUD) hide.                     |
| `cursor_idle_hide_delay`                        | `3.0`      | Seconds of pointer inactivity before hiding the cursor (`0` disables auto-hide).                   |
| `double_click_grace_period`                     | `0.50`     | Double-click timing window in seconds, with a 12 px click radius.                                  |
| `show_fps`                                      | `false`    | Show the diagnostics overlay in the top-right corner.                                              |
| `resize_border_size`                            | `6`        | Floating-window resize hit area in pixels.                                                         |
| `startup_window_mode`                           | `floating` | `floating` or `fullscreen`.                                                                        |
| `single_instance`                               | `true`     | Reuse the existing window for new file-open requests.                                              |
| `check_for_updates`                             | `true`     | Check GitHub for a newer release at launch and every `update_check_interval_hours` hours. An update found this way only adds a chip beside the title-bar buttons until it is clicked. |
| `update_check_interval_hours`                   | `6`        | Hours between automatic update checks (`1`-`720`, i.e. up to 30 days). The stamp of the last check is kept in `state.ini`, so relaunching inside the interval asks GitHub nothing. |
| `window_title_show_full_path`                   | `auto`     | `auto` = filename in floating, full path in fullscreen. `true` = always full path. `false` = filename only. |
| `copy_path_separator`                           | `forward_slash` | Separator the `Copy Path` rows on the title bar and breadcrumb bar write: `forward_slash` (`Photos/Trips/Harbor.jpg`) or `native` (as Windows prints it). |
| `vsync`                                         | `true`     | Enable vsync to reduce tearing.                                                                    |
| `metadata_cache_max_size_mb`                    | `1024`     | Max on-disk size of the metadata cache in MiB, enforced by evicting oldest-written records first (no entry-count cap); older record shapes migrate in place on open instead of wiping the cache. `0` disables the cap. |
| `masonry_metadata_ram_cache_limit_mb`           | `2048`     | Maximum RAM budget in MiB for per-folder Masonry metadata preload snapshots.                       |
| `theme`                                         | `system`   | UI color theme: `system` (follow Windows), `light`, or `dark`.                                     |
| `background_rgb`                                | `0, 0, 0`  | Viewer canvas background color as an RGB triplet (the picture area only; menus, popups, tooltips, and dialogs keep their theme surfaces). |
| `marked_file_border_rgb`                        | `94, 214, 255` | Border color for marked item boxes and the `MARKED` badge outline as an RGB triplet.           |
| `fullscreen_mode`                               | `borderless` | `borderless` = whole display, taskbar covered. `windowed` = whole display above the taskbar, so a non-auto-hide taskbar stays visible. |
| `fullscreen_reset_fit_on_mode_switch`           | `true`     | Fit media when switching between floating and fullscreen.                                          |
| `manga_long_strip_reset_fit_on_fullscreen_exit` | `true`     | Fit long-strip view when returning from solo fullscreen.                                           |
| `fullscreen_remember_view_state_in_ram`         | `true`     | Remember zoom/pan/rotation per image for the current fullscreen session.                           |
| `fullscreen_native_window_transition`           | `true`     | Use Windows maximize/restore animations during fullscreen transitions.                             |
| `maximize_to_borderless_fullscreen`             | `true`     | Make the maximize button enter borderless fullscreen instead of a maximized floating window.       |
| `floating_mode_remember_position`               | `true`     | Keep floating window position and size cap between files.                                          |
| `confirm_delete_to_recycle_bin`                 | `true`     | Show confirmation modal before deleting to Recycle Bin.                                            |
| `auto_unmark_after_paste`                       | `true`     | Clear the marked selection after a successful paste.                                               |
| `zoom_animation_speed`                          | `20`       | Floating autosize zoom spring speed (`0`-`60`). `0` snaps instantly. Scroll zoom uses its own fixed spring. |
| `precise_rotation_step_degrees`                 | `2.0`      | Degrees per `Ctrl+Up` / `Ctrl+Down`.                                                               |
| `zoom_step`                                     | `1.02`     | Scroll-wheel zoom multiplier. Floating applies `zoom_step ^ 13` per notch to match fullscreen.     |
| `ctrl_scroll_up_pan_speed_px_per_step`          | `20.0`     | Upward vertical pan distance in pixels per `Ctrl+scroll_up` step.                                  |
| `ctrl_scroll_down_pan_speed_px_per_step`        | `20.0`     | Downward vertical pan distance in pixels per `Ctrl+scroll_down` step.                              |
| `shift_scroll_up_pan_speed_px_per_step`         | `20.0`     | Horizontal pan speed for `Shift+scroll_up`, normalized to viewport width (`20.0` = 8% per step).   |
| `shift_scroll_down_pan_speed_px_per_step`       | `20.0`     | Horizontal pan speed for `Shift+scroll_down`, normalized to viewport width (`20.0` = 8% per step). |
| `scroll_vertical_power`                         | `1.0`      | Multiplier applied to every vertical (scroll up/down) wheel notch.                                 |
| `scroll_horizontal_power`                       | `1.0`      | Multiplier applied to every horizontal (scroll left/right) wheel notch.                            |
| `scroll_vertical_max_steps_per_event`           | `6`        | Per-event cap on normalized vertical wheel steps (1-25).                                           |
| `scroll_horizontal_max_steps_per_event`         | `6`        | Per-event cap on normalized horizontal wheel steps (1-25).                                         |
| `scroll_vertical_points_per_tick`               | `50`       | Trackpad point delta that counts as one vertical wheel tick (10-200).                              |
| `scroll_horizontal_points_per_tick`             | `50`       | Trackpad point delta that counts as one horizontal wheel tick (10-200).                            |
| `invert_vertical_scroll`                        | `false`    | Treat physical scroll up as scroll down and vice versa inside the app only.                        |
| `invert_horizontal_scroll`                      | `false`    | Treat physical scroll left as scroll right and vice versa inside the app only.                     |
| `max_zoom_percent`                              | `1000`     | Maximum zoom level as a percentage.                                                                |

## Long Strip and Masonry

| Key                                            | Default         | Meaning                                                                |
| ---------------------------------------------- | --------------- | ---------------------------------------------------------------------- |
| `manga_drag_pan_speed`                         | `1.0`           | Drag-pan multiplier.                                                   |
| `manga_wheel_impulse_per_step`                 | `2400.0`        | Velocity per wheel step.                                               |
| `manga_wheel_decay_rate`                       | `11.0`          | Wheel momentum decay.                                                  |
| `manga_wheel_max_velocity`                     | `9000.0`        | Wheel velocity cap.                                                    |
| `manga_wheel_edge_spring_hz`                   | `4.5`           | Edge overscroll return stiffness.                                      |
| `manga_inertial_friction`                      | `0.33`          | Keyboard / page / autoscroll friction.                                 |
| `manga_arrow_scroll_speed`                     | `140`           | Base arrow-key pan distance.                                           |
| `masonry_items_per_row`                        | `5`             | Number of columns in Masonry (capped by `masonry_items_per_row_max`).  |
| `masonry_items_per_row_max`                    | `10`            | Upper limit for `masonry_items_per_row` (2-100).                       |
| `manga_play_button_opacity`                    | `33`            | Opacity in percent (`0`-`100`) of the white play button drawn over video and animated-image placeholders in Long Strip, Masonry, and Gallery tiles. `0` hides the glyph; `100` is fully opaque. |
| `manga_virtualization_backend`                 | `rtree`         | Viewport spatial index backend: `auto`, `linear`, or `rtree`.          |
| `manga_autoscroll_dead_zone_px`                | `14.0`          | Freehand autoscroll dead zone around the anchor.                       |
| `manga_autoscroll_base_speed_multiplier`       | `5.0`           | Base autoscroll speed multiplier.                                      |
| `manga_autoscroll_min_speed_multiplier`        | `0.6`           | Lower autoscroll speed bound.                                          |
| `manga_autoscroll_max_speed_multiplier`        | `14.0`          | Upper autoscroll speed bound.                                          |
| `manga_autoscroll_curve_power`                 | `2.0`           | Speed curve power from center to edge.                                 |
| `manga_autoscroll_min_speed_px_per_sec`        | `80.0`          | Absolute minimum autoscroll speed.                                     |
| `manga_autoscroll_max_speed_px_per_sec`        | `14000.0`       | Absolute maximum autoscroll speed.                                     |
| `manga_autoscroll_horizontal_speed_multiplier` | `1.0`           | Horizontal axis autoscroll speed multiplier.                           |
| `manga_autoscroll_vertical_speed_multiplier`   | `1.0`           | Vertical axis autoscroll speed multiplier.                             |
| `manga_autoscroll_circle_fill_alpha`           | `50`            | Opacity of the autoscroll anchor circle fill (`0`-`255`).              |
| `manga_autoscroll_arrow_rgb`                   | `140, 190, 255` | Color of the autoscroll direction arrow as an RGB triplet.             |
| `manga_autoscroll_arrow_alpha`                 | `50`            | Opacity of the autoscroll direction arrow (`0`-`255`).                 |

## Image

All keys live under **Apply Metadata** in Settings → Image and apply live; turning one on or off reloads the views. A disabled standard is never extracted or parsed, and the XMP sub-toggles stay disabled while XMP itself is off.

| Key | Default | Meaning |
| --- | --- | --- |
| `metadata_exif` | `true` | Read EXIF and apply orientation, rotation and flip in every mode. |
| `metadata_iptc` | `false` | Read IPTC editorial tags (copyright, headline, caption, credit, keywords); describes the picture, never changes how it is drawn. |
| `metadata_xmp` | `false` | Master switch for the two XMP rows below. |
| `metadata_xmp_orientation` | `false` | Apply XMP orientation (`tiff:Orientation` / `crs:Orientation`) when XMP is on. |
| `metadata_xmp_adjustments` | `false` | Apply best-effort Camera Raw/Lightroom `crs:*` crop and tonal adjustments when XMP is on. |
| `metadata_c2pa` | `false` | Read C2PA Content Credentials claims (signer, edit history, AI declarations); nothing is verified. |
| `metadata_icc` | `false` | Transform an embedded ICC profile to sRGB for display, so wide-gamut files (Display P3, Adobe RGB, ProPhoto) are not washed out. |
| `metadata_makernotes` | `false` | Parse the proprietary MakerNotes block and use its orientation as a fallback when EXIF has none. |

## Video

| Key                              | Default    | Meaning                                                                                                   |
| -------------------------------- | ---------- | --------------------------------------------------------------------------------------------------------- |
| `muted_by_default`               | `remember` | `true`, `false`, or `remember` (uses the last muted state).                                               |
| `default_volume`                 | `remember` | Initial volume as a fixed decimal (`0.0`–`1.0`, up to 2 decimal places) or `remember`.                    |
| `loop`                           | `true`     | Loop videos at end-of-stream.                                                                             |
| `seek_policy`                    | `adaptive` | `adaptive` (keyframe while dragging, accurate on release), `accurate`, or `keyframe`.                     |
| `prefer_hardware_decode`         | `true`     | Prefer hardware decoders (D3D12 / D3D11).                                                                 |
| `disable_hardware_decode`        | `false`    | Force software decode. Overrides `prefer_hardware_decode`.                                                |
| `video_alpha_opaque_fallback`    | `true`     | Decode VP8/VP9 WebM alpha videos as opaque when the alpha decoder fails instead of failing to load.       |
| `videos_only_navigation`         | `true`     | Skip non-video files when navigating in video-like playback mode.                                         |
| `priority_previous_file_binding` | `pageup`   | Priority shortcut for previous file while a solo video is playing (`none` disables).                      |
| `priority_next_file_binding`     | `pagedown` | Priority shortcut for next file while a solo video is playing (`none` disables).                          |
| `priority_play_pause_binding`    | `space`    | Priority shortcut for play/pause while a solo video or animated image is open (`none` disables).                            |

### Subtitles

Subtitle appearance applies to external sidecars and embedded text tracks, in solo video and in Long Strip/Masonry video tiles. All of it is live: the Settings preview and any playing video update as you edit.

| Key | Default | Meaning |
| --- | --- | --- |
| `subtitle_font_family` | `default` | `default` (built-in face), `sans_serif` (Segoe UI), `clean_sans` (Arial), `wide_sans` (Verdana), `serif` (Georgia), or `monospace` (Hack). System faces are read lazily from the Windows fonts folder; a missing file falls back to `default`. |
| `subtitle_font_size_percent` | `100` | Text size as a percent of the automatic size (`50`-`250`). `100` is exactly the original size. |
| `subtitle_text_color` | `255, 255, 255` | Text color as an RGB triplet. |
| `subtitle_text_opacity` | `100` | Text opacity in percent (`10`-`100`). |
| `subtitle_bold` | `false` | Draw all text bold, in addition to bold runs the subtitle file marks. |
| `subtitle_italic` | `false` | Draw all text italic, in addition to the file's italic runs. |
| `subtitle_underline` | `false` | Underline all text, in addition to the file's underlined runs. |
| `subtitle_text_edge` | `none` | `none`, `shadow` (soft drop shadow), or `outline` (stroke in eight directions, best with a low background opacity). |
| `subtitle_bg_color` | `0, 0, 0` | Pill background color as an RGB triplet. |
| `subtitle_bg_opacity` | `71` | Pill opacity in percent (`0`-`100`). `0` draws no pill and no pill shadow, so text floats over the video. |
| `subtitle_bottom_margin_percent` | `3` | Gap between the bottom subtitle block and the video edge, as a percent of the video height (`0`-`20`). |
| `subtitle_exact_ass` | `true` | Render ASS/SSA subtitles with libass (GStreamer's `assrender`) instead of the app's text overlay, so their own styles, positioning and karaoke are exact. Needs the `assrender` plugin; SRT/VTT and any failed render keep the normal overlay. |


## Performance

| Key                                 | Default | Meaning                                                                                                                                                                                                                                                     |
| ----------------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `show_fps_update_interval_ms`       | `500`   | Diagnostics overlay refresh cadence in milliseconds.                                                                                                                                                                                                        |
| `show_loading_spinners`             | `true`  | Animate a loading spinner on Long Strip, Masonry, and Gallery tiles waiting more than 300 ms for their texture.                                                                                                                                             |
| `solo_navigation_loading_delay_ms`  | `500`   | Delay in milliseconds before the subtle loading overlay (spinner + `Loading next image/video...`) appears over the previous frame when navigating next/previous in Floating or Solo Fullscreen, or before the full-screen `Loading folder...` card appears when jumping into a folder in Gallery or Masonry. Below it the previous image/video or folder stays undisturbed; a folder scan is cancellable from the card's Back button (or Esc) and returns to the previous folder state. `0` shows the overlay immediately. |
| `solo_navigation_loading_overlay_opacity` | `33` | Opacity in percent (`0`-`100`) of the navigation loading overlay's dim scrim and pill. `100` is the full-strength overlay, lower values let more of the previous frame show through; `0` hides the backing entirely. The spinner and loading text stay opaque so they remain readable. |
| `anim_hover_delay_ms`               | `0`     | Delay in milliseconds after an animated tile (GIF/WebP/APNG) becomes hovered/centered before its preparation starts; `0` is instant (including mid-scroll). Higher values debounce scroll churn so passed-over tiles never decode. |
| `use_hardware_acceleration`         | `true`  | Master switch for hardware-accelerated paths.                                                                                                                                                                                                               |
| `enable_d3d12`                      | `true`  | Prefer D3D12 decoders (falls back to D3D11).                                                                                                                                                                                                                |
| `max_decode_megapixels`             | `256`   | Largest still image the decoder opens, in decimal megapixels (`width x height / 1,000,000`); raise it for 150-200 MP panoramas, lower it to cap RAM. The Settings slider covers 8-1024; typing in the number box or editing this key accepts any larger value (e.g. `10000`) as it stands. |
| `large_decode_threshold_megapixels` | `16`    | Images above this size count as large: they take the limited slots below and are the ones checked against free RAM. Slider 8-256; typed or hand-edited values are honoured as they stand.                                                                    |
| `parallel_large_decodes`            | `1`     | How many images above the threshold may decode at once, 1-2. 1 keeps memory bandwidth and heap contention bounded during a gallery sweep; 2 is the ceiling.                                                                                                 |
| `decode_memory_guard`               | `true`  | Refuse a decode that needs more than half of the memory Windows reports as available, instead of thrashing the pagefile.                                                                                                                                    |
| `texture_cache_vram_limit_mb`       | `1024`  | Budget in MiB for textures the gallery/long-strip cache keeps resident. Nothing is evicted below it; least-recently-used off-screen tiles are released only when it is exceeded. Visible tiles are never evicted, and decoded tiled-page pixels count too.   |

The four decode rows form the **Decode limits** card in Settings -> Performance; the cache
budgets (`metadata_cache_max_size_mb`, `masonry_metadata_ram_cache_limit_mb`,
`texture_cache_vram_limit_mb`) form the **Caches** card. For the two megapixel
rows the slider range is a convenience: typing a number into the box next to it, or writing the
key in the preset file, is not limited to that range, and the value is used exactly as written.

## Quality

| Key                             | Default    | Meaning                                                                           |
| ------------------------------- | ---------- | --------------------------------------------------------------------------------- |
| `downscale_filter`              | `lanczos3` | Downscale filter for the CPU decode path (solo stills, thumbnails, strip/page decodes before upload). The GPU scaling shader picks its own kernel from the texture filter and the actual scale ratio. |
| `gif_resize_filter`             | `triangle` | CPU resize filter for animated-image (GIF/WebP/APNG) frames.                                     |
| `texture_filter_static`         | `linear`   | GPU texture filtering for static images.                                          |
| `texture_filter_animated`       | `linear`   | GPU texture filtering for GIF / animated WebP / APNG.                                             |
| `texture_filter_video`          | `linear`   | GPU texture filtering for video.                                                  |
| `manga_mipmap_static`           | `true`     | Enable mipmaps for static textures in Long Strip / Masonry.                       |
| `manga_mipmap_video_thumbnails` | `true`     | Enable mipmaps for video thumbnails in Long Strip / Masonry.                      |
| `manga_mipmap_min_side`         | `128`      | Minimum texture side before mipmaps are generated.                                |

Supported values:

- Themes: `system`, `light`, `dark`
- Scaling filters: `nearest`, `triangle`, `catmullrom`, `gaussian`, `lanczos3`
- Texture filters: `nearest`, `linear`
- Startup window modes: `floating`, `fullscreen`
- Video seek policies: `adaptive`, `accurate`, `keyframe`

## Updates

| Key                            | Default | Meaning                                                                                                        |
| ------------------------------ | ------- | -------------------------------------------------------------------------------------------------------------- |
| `check_for_updates`            | `true`  | Read the newest GitHub release's `version.txt` at launch and every `update_check_interval_hours` hours. Found updates only add a title-bar chip; nothing is downloaded until it is clicked. |
| `update_check_interval_hours`  | `6`     | Hours between automatic checks (`1`-`720`). The last check's Unix time is stored in `state.ini` (`last_update_check_unix`), so a relaunch inside the interval does not check again. **Check now** in the **Updates** card asks immediately and restarts the interval. |

## Theme

The `theme` key takes `system` (default), `light`, or `dark`, and applies live: the viewer chrome,
title bar, breadcrumbs, media bars, Settings, Stash, and the detached dialogs all switch together,
and the native title bars of the secondary windows follow through DWM's immersive dark-mode
attribute. `system` tracks the Windows app-mode setting. The picture keeps the configured
`background_rgb` in every theme; that canvas colour never tints menus, popups, tooltips, or
dialogs.
