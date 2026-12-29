# Changelog

## [0.5.9] - Unreleased

### Fixed

- Long Strip keeps its cache through solo fullscreen, so returning no longer freezes or flashes.
- Returning from solo fullscreen to floating remembers it, so maximizing goes back to solo.
- Strip re-entry no longer paints a gray gap before the first image or video appears.

## [0.5.8] - 2026-12-21

### Added

- Opening a large folder keeps the last folder visible and shows a loading card.
- Back or Esc on the loading card cancels the jump and leaves the previous folder intact.
- New Play button opacity setting (0–100%, default 33%) controls tile play glyphs.
- `RIV_ZOOM_TRACE=1` now logs floating zoom transitions for diagnostics.
- `RIV_DIAG` now logs native window move timing and message counts.

### Changed

- Floating window drags now use the native Windows move loop for smoother motion.
- Wheel shortcuts now accept every Ctrl, Shift, and Alt combination.
- "Delete from Stash" is renamed to "Remove from Stash".
- Command-bar tooltips now open above their buttons instead of below.
- The Masonry warmup overlay now says "close to continue in Gallery mode".

### Fixed

- Startup and close no longer flash the background before the window is ready.
- Fullscreen, maximize, and layout switches no longer flash the desktop or old frame.
- Cross-monitor Win+Shift+Arrow moves land once, at the final rectangle, without jumping.
- Leaving fullscreen restores the floating position, size, zoom, and pan you left.
- Layout switches wait for the window to reach its new size before drawing.
- Strip fullscreen transitions now keep their fit frame and never show gray placeholders.
- `background_rgb` no longer tints menus and tooltips in dark mode.
- Solo retained placeholders no longer corrupt cached textures or reuse stale frames.
- A reopened parked viewer no longer flashes a stale frame before drawing.
- Floating resizes no longer drift across DPI scales, and side windows maximize cleanly.

## [0.5.7] - 2026-12-19

### Added

- Next and previous keep the current image on screen while the next one loads.
- New loading overlay opacity setting (0–100%, default 33%) for those waits.
- Wheel scroll settings now tune both axes and can flip up/down and left/right.
- Video seeks now use container keyframes for more accurate positioning.

### Changed

- Every shortcut row now has a Capture Input button beside its field.
- Settings → Shortcuts now covers more actions, including reset zoom and undo/redo.
- Modifier rows now record full chords like Ctrl+Shift instead of the last key.
- Pan shortcuts are split into directional rows, with old bindings migrated on load.
- The legacy no-GStreamer installer is renamed so legacy installers sort together.
- Numpad keys now bind separately from the main keyboard keys.
- Capture Input now records keys, modifier chords, mouse clicks, and wheel input.

### Fixed

- Video seeks now land on the requested frame, and rapid seek drags coalesce.
- Interlaced MPEG-2 (DVD) videos now deinterlace correctly.
- Floating next/previous keeps the window centred and shaped around the new image.
- Launching the app again now restores a minimized viewer.
- Zoom-level refresh loads no longer flash the loading overlay.
- Old preset bindings now migrate on every load path.
- Horizontal wheel scrolling now behaves like vertical wheel scrolling.
- Double and triple clicks select words and lines like Notepad in text fields.
- The click that opens Capture Input can no longer bind itself.
- Other shortcuts are disabled while Capture Input is recording a binding.
- `Ctrl+Q` no longer quits the app and can now be bound like any shortcut.
- Wheel actions now fire once per notch instead of skipping several files.
- Next/previous now works immediately after opening a file in solo and floating.
- Volume sliders now follow the cursor immediately while dragging.

## [0.5.6] - 2026-12-10

### Added

- Animated PNG (APNG) files now play in Solo, Long Strip, Masonry, and thumbnails.
- Opening a playing GIF, APNG, or WebP in Solo now continues without restarting.
- New animation hover delay setting (0–2000 ms, default 0) avoids decoding passed tiles.
- Masonry warmup can now be minimized to the background or closed to keep browsing.

### Changed

- Large GIFs now show their first frame instantly and stream the rest in the background.
- Scrolling past animated images no longer stutters, and focus loss parks them in place.
- Animations and videos now start immediately on mouse scroll.
- The metadata cache now evicts by size (default 1024 MiB) instead of entry count.
- Release builds no longer stop a running app during `cargo test --release`.

### Fixed

- The video seekbar thumb no longer flashes to zero after seeking.
- Space pauses animated images in Solo; still images still use Space to mark.
- Menus no longer slide under the seekbar near the bottom edge.
- Loading spinners now take priority over play glyphs on tiles.
- Off toggles are now clearly visible in dark mode.
- Animated-image transport buttons now match the video play/pause icon.

## [0.5.5] - 2026-12-10

### Added

- EXIF orientation now applies to photos by default, with IPTC, XMP, C2PA, and ICC opt-in.
- New View Metadata window shows each metadata standard with a copyable report.
- Subtitle appearance is now customizable: font, size, colours, effects, and margin.
- `.ass` and `.ssa` subtitles now render with exact styles, positioning, and karaoke.
- Camera RAW files (40 formats) now browse and decode with the Windows RAW codec.
- Settings → Files now has a Default app button to re-register all supported file types.

### Changed

- Solo, zoom, and grid rendering is faster with cached dimensions and mipmapped stills.

### Fixed

- Subtitle and audio track switching now works reliably and keeps your picks.
- File menus now scroll only when the window has no room for them.
- Launching with a camera RAW file no longer crashes before the window opens.
- Settings toggle labels no longer cut off next to empty space.

## [0.5.4] - 2026-12-07

### Changed

- Opening a Masonry or Gallery video in Solo now upgrades to full quality without a stutter.
- After an update, the restarted app now reopens the file you had open.

### Fixed

- The title-bar update chip now fits its label and is centred correctly.

## [0.5.3] - 2026-12-06

### Fixed

- Legacy `config.ini` migration no longer wipes `state.ini` and saved user presets.
- Fixed volume level in Settings → Video now accepts fractional values like 0.3.
- Creating, loading, and deleting presets now applies settings immediately and reliably.
- Custom values like extra Masonry columns now survive restarts.
- Old `config.ini` files now clean up deprecated aliases and stray BOMs.
- Anamorphic videos now use their true shape in tiles and previews.
- Deep scrolling in Long Strip, Masonry, and Gallery no longer freezes short of target.

## [0.5.2] - 2026-12-06

### Added

- Opening a playing grid or strip video in Solo now continues seamlessly from the same spot.
- Right-click now offers Copy, Copy Path, and Open Path on chrome text and breadcrumbs.
- New `copy_path_separator` setting switches copied paths between slash styles.
- New `update_check_interval_hours` setting (1–720 hours, default 6) controls update checks.
- New Check for updates now button in Settings → General → Updates.

### Changed

- Video thumbnails and playback now match colour, fixing darkened BT.709 clips.
- Rotated and anamorphic videos now get correctly shaped thumbnails.
- Tile video previews now use the zero-copy GPU path at tile size.
- HEVC/H.265 thumbnails now come from the software decoder instead of the shell.
- Diagnostic logging now covers video thumbnail and hover-playback decisions.
- Update checks now respect the interval between launches instead of running every time.

### Fixed

- Switching modes no longer pops the bottom seekbar and layout overlays.
- Hovering a video no longer misses its first frames or flashes a play glyph.
- Paused or scrolled-away videos keep their last frame instead of resetting.
- Upgrading a Solo video to full quality now keeps the exact position, even early on.
- The Solo loading spinner is now centred on its text.
- The title-bar menu now fits its widest label, and long entries no longer clip.
- Breadcrumb subfolder menus now size correctly for each crumb.

## [0.5.1] - 2026-12-06

### Changed

- Startup is now about 52% faster cold and 40% faster warm when opening images in Floating.
- Third-party notices now live in one `LICENSES` folder, which the installer ships as a whole.

### Fixed

- The native title bar now follows the app theme in the main, Settings, Stash, and dialog windows.
- The Gallery, Masonry, and Long Strip layout buttons are now readable in the light theme.
- Fullscreen Masonry, Gallery, and Long Strip tiles no longer get stuck unloaded or low-resolution.
- Masonry tiles no longer shift after warmup finishes.
- Loading spinners now stay visible continuously until full quality arrives.
- HEVC/H.265 video tiles without a software decoder now show thumbnails instead of gray placeholders.
- Anamorphic and rotated videos now display at their true aspect ratio in thumbnails and playback.
- Corrupted or unplayable videos now stop spinning, show an X, and explain the real error.
- Right-click on the Solo error view now opens navigation and file actions normally.

## [0.5.0] - 2026-12-06

### Added

- Automatic update checks with a title-bar chip that downloads and installs updates.
- New `theme` setting with system, light, and dark choices, applied live everywhere.
- New `masonry_items_per_row_max` setting raises the Masonry column limit up to 100.
- New `texture_cache_vram_limit_mb` setting (64–8192 MiB, default 1024) bounds cached textures.
- Tall images are now sliced into strips so long webtoons keep their full width.
- New `--probe-gpu` and `--probe-gpu-play` headless GPU diagnostic probes.

### Changed

- The renderer now runs on wgpu 30 with DX12, GPU image scaling, and zero-copy video.
- Thumbnails now decode in screen order and drop work far off screen.
- The texture cache now evicts by size, and one VRAM budget is the only retention limit.
- The CUDA video path and `enable_cuda` setting are removed; old config keys are ignored.
- The fixed 4 GiB decode ceiling is gone; limits now follow the megapixel setting.
- Decode limits can now be typed or written above the slider ranges, and larger values apply.
- `large_decode_threshold_megapixels` default is now 16, with at most 2 parallel large decodes.
- Video dimension probes and thumbnails now use software decoders.
- Thumbnails now decode at the needed size and sharpen only after scrolling stops.
- Manga placeholders no longer show a second hourglass behind the loading spinner.

### Fixed

- Borderless fullscreen now fills the screen edge to edge, with a working close button.
- Large 4096×6216 videos no longer crash the GPU or stall, and play smoothly.
- The viewer now uses DX12 on Windows instead of falling back to Vulkan.
- Videos no decoder can play now fail cleanly instead of spinning forever.
- Video thumbnails no longer copy the full decoded frame.
- Malformed deeply nested MP4 files are now refused safely instead of crashing.
- Masonry hover autoplay now works again without exhausting GPU memory.
- Videos that decode silently now retry other decoders and show an error if none work.
- Scrolling away and back no longer re-decodes thumbnails, and jumps keep pending work.
- A lost GPU device is now logged and closed cleanly instead of killing the process.

## [0.4.8] - 2026-11-25

### Added

- New Decode Limits settings in Settings → Performance let stills up to 256 MP open.
- New `decode_memory_guard` setting (on by default) blocks decodes over half of free RAM.
- `large_decode_threshold_megapixels` and `parallel_large_decodes` tune large image decoding.

### Changed

- README rewritten with badges, artwork, navigation, and a full section layout.

### Fixed

- Large 144–200 MP JPEGs and PNG/WebP/TIFF files above 64 MP now open instead of failing.

## [0.4.7] - 2026-11-25

### Added

- Floating scroll zoom now uses a layered preview window so zooming never flickers or tears.
- Zooming now anchors on the centre and then zooms around the cursor, with a smooth zoom-out.
- Clicks, drags, and shortcuts made during a zoom are now delivered exactly once afterwards.

### Changed

- Floating autosize now keeps the image shape down to a 48 pt side and stops fighting zoom.
- Floating window drags now ignore the first 4 px so click tremor no longer nudges the window.
- Double-click grace period default is now 0.5 s with a 12 px click radius.

### Fixed

- Floating zoom no longer flickers, tears, or shows the desktop through a one-frame hole.
- Input is no longer dropped or doubled after zooming, including double and right clicks.
- Repeated scrolling no longer stalls from bitmap reallocation and unpaced updates.
- Autosize and leftover scroll momentum no longer snap the window back after a zoom.

## [0.4.6] - 2026-11-23

### Added

- File and Stash menus now offer Open in Default App and Open With... using the system picker.
- The new RIV app icon now appears at every Windows size and surface, including the uninstaller.

### Changed

- Requesting Open With while fullscreen now exits fullscreen first, then opens the picker.
- Taskbar buttons now group under the installer's app identity.

### Fixed

- Video startup no longer flashes an off-screen or misplaced window before its first frame.
- Windows are no longer clamped completely off the left edge of a display.
- The bug report issue template now appears again in GitHub's new issue chooser.

## [0.4.5] - 2026-11-17

### Added

- Fullscreen and layout switches now use a snapshot cover overlay to prevent tearing and flashes.
- Stash now supports Ctrl+C, Ctrl+X, and Delete, with badges and selected file counts.
- Stash's caption now shows the selected count and current cursor position.
- GitHub now has bug report, feature request, and performance issue templates.

### Changed

- Stash and Settings windows now save their size and position in physical pixels across monitors.
- The breadcrumb bar now supports direct editing of folder and file paths.

### Fixed

- The Stash scrollbar no longer stops early in large collections.
- Fullscreen and snap placement across mixed-DPI displays no longer lands off target.

## [0.4.4] - 2026-11-14

### Added

- New Stash window to manage, filter, preview, and organize marked files with drag and drop.
- Undo and redo (Ctrl+Z and Ctrl+Y) now cover deletes, renames, and Stash removals.
- Delete and rename confirmations now open as detached, resizable windows.
- New `floating_mode_remember_position` setting keeps window position and size across files.
- Settings rows now have a Reset to Default right-click menu.

### Changed

- Closing the viewer now keeps Settings and Stash open and restores the viewer when reopened.
- Solo view trips from Long Strip or Masonry now keep their scroll and camera position.
- Shortcuts, configuration, diagnostics, and troubleshooting now have their own docs.

### Fixed

- Reopening a viewer closed in fullscreen returns straight to fullscreen with its view.
- Stash tile sizes and gaps no longer shift while resizing the window.
- Text field hints are now centred and padding clicks no longer select at the line start.
- Confirmation dialog close buttons now cancel the dialog.
- Stash detail previews now decode at their display size and fit the window height.

## [0.4.3] - 2026-11-11

### Fixed

- Corrupt GIFs no longer peg the CPU in strip or Masonry views; they are marked unloadable.
- Videos whose thumbnail fails no longer show as errors or exhaust the retry budget.

## [0.4.2] - 2026-11-10

### Added

- New Settings window with tabs, search, presets, reset to defaults, and auto-loading.
- Crisp vector icons now appear across menus, video controls, and Settings.
- New `-legacy` SSE4.2 build and installer alongside the default AVX2 build.
- Scroll-wheel zoom now uses a 10% notch by default.
- VP8/VP9 alpha WebM files now fall back to opaque playback when alpha decoding fails.
- New `--probe-video` diagnostic flag reports the alpha playback path for WebM.
- Environment-gated crash and freeze diagnostics are now available for troubleshooting.

### Changed

- Opening Settings while it is already open now refocuses the existing window.
- The title bar now hides the file name before the metadata on narrow windows.
- Video transport controls are now drawn as one consistent set of vector glyphs.
- Complete third-party notices now ship with the installers and GStreamer runtime.
- Release builds now use fat LTO, while development builds use thin LTO.
- The minimum supported Rust version is now 1.99.

### Fixed

- Stuck or corrupted manga tiles now self-heal instead of stalling loading.
- A stuck video decoder now falls back to software instead of blocking playback.
- VP8/VP9 alpha WebM videos now show thumbnails and play buttons again.
- Previous and next arrows and the mute button now render crisply.
- Video thumbnails no longer starve the UI and background workers.
- Dragging floating windows by the full chrome bar and multi-monitor scaling now behave.
- Oversized textures and allocations are now rejected before decoding.
- Video probes now cool down per file after a timeout instead of blocking all videos.

## [0.4.1-rc.5] - 2026-08-12

### Changed

- Exiting the app now cancels pending loads and probes and shuts down cleanly.
- A timed-out video load now retries with the next decoder tier instead of failing.
- Unstable AV1 hardware decoders are now demoted proactively, fixing freezes on some NVIDIA setups.

### Fixed

- A hung hardware video decoder no longer freezes navigation; calls time out with an error.
- Thumbnails and dimension probes now time out instead of hanging on stuck decoders.
- A video that stops delivering frames is now detected and switched to working decoders.

## [0.4.1-rc.4] - 2026-06-03

### Added

- Fullscreen now remembers zoom and pan across fullscreen and floating switches.
- Long Strip can now reset to fit when returning from solo fullscreen.
- Launching without a file now opens a 500×500 window ready for drag and drop.
- Manga video preview controls are now hidden in Masonry and Gallery, kept in Long Strip.

### Changed

- Solo image quality refreshes in floating mode no longer disturb the current view.
- Fullscreen view memory can now be disabled to clear cached states on exit.

### Fixed

- Media placeholders no longer show stale or blank frames during swaps.

## [0.4.1-rc.3] - 2026-05-21

### Added

- New `window_title_show_full_path` setting (auto, true, or false) controls title-bar paths.

### Changed

- Solo image loading now picks texture sizes more carefully and prewarms neighbours.
- Masonry warmup now pauses and resumes across mode switches without losing progress.
- Closing the window now exits faster with less per-frame work.

## [0.4.1-rc.2] - 2026-05-15

### Changed

- Internal image resizing was consolidated with no visible behavior or format changes.

## [0.4.1-rc.1] - 2026-05-14

### Added

- New Gallery fullscreen layout alongside Long Strip and Masonry.
- Gallery now has its own shortcut names, defaults, and config section.
- Solo fullscreen preloading now favours the direction you are navigating.

### Changed

- Folder listings now normalize folder entries consistently across navigation.
- Gallery now shares cached folder size metadata with Masonry.

## [0.3.9] - 2026-05-14

### Added

- Animated WebP playback with streaming frames in Solo.
- GIF and WebP frame-rate overrides with presets, slider, and manual input.
- Fullscreen breadcrumb bar with history, back/forward/up, and subfolder menus.
- Marking shortcuts across modes, plus bulk cut, copy, paste, delete, and rename.
- `.lnk` shortcuts now resolve to their target folders during navigation.
- New `videos_only_navigation` setting keeps next/previous within videos.
- Crash logs are now written to `panic.log` on Windows.
- Symlinked files and folders now show up in directory listings.
- Hardware acceleration switches and D3D12/CUDA capability readouts in Settings.
- Breadcrumb subfolder menus now list available drives at a drive root.

### Changed

- Hardware decoding now prefers D3D12, then D3D11, with optional CUDA ranking.
- Pasting marked files can optionally unmark them afterwards.
- Video position, mute, and volume now carry over more reliably between modes.
- Seamless video transitions reuse the active frame instead of flashing thumbnails.
- The FPS overlay refresh is now throttled and aligned with the monitor refresh rate.
- The metadata cache now stores only dimensions, type, and animation details and rebuilds itself.
- WebP animation detection now reads headers only instead of decoding the file.
- Sliders scroll more smoothly and no longer change with stray wheel input.
- Masonry warmup now moves past stalled probes and defers its first pass.
- Explorer reveal no longer opens several windows at once.
- The breadcrumb toggle button is now crisper, and its visibility persists across restarts.

### Fixed

- Solo video textures no longer show frames from an unrelated video.
- Seek and volume drags now finish even if the pointer is released outside the slider.
- Video resumes and seeks no longer jump on tiny offsets.
- Stale hover previews no longer reappear during dense Masonry navigation.
- Video layouts no longer squash when frames are downscaled at low zoom.
- Old or corrupted metadata cache files are now recreated cleanly on open.

## [0.3.9-rc.7] - 2026-05-10

### Added

- Manual frame-rate input for animated GIF and WebP playback overrides.
- Symlinked files and folders now appear in directory scans.

### Changed

- The metadata cache now stores only dimensions, file type, and animation and resets old caches.
- WebP animation detection now reads headers only instead of decoding the file.
- Masonry warmup now defers its first pass until after first paint.
- Volume and FPS sliders now resist stray wheel input.
- Windows CJK font loading now rechecks the font path before loading.

### Fixed

- Corrupted or old metadata cache files are now recreated on open.

## [0.3.9-rc.6] - 2026-05-09

### Added

- Crash reports are now written to `panic.log` in the temp folder on Windows.

### Changed

- Breadcrumb subfolder popups now keep stable focus per active segment.
- Masonry warmup progress now stays visible briefly even on fast scans.
- Explorer reveal no longer opens extra windows.

### Fixed

- Seek and volume drags now finish if you release outside the control.
- Breadcrumb subfolder popups now handle empty folders and scrolling more steadily.

## [0.3.9-rc.5] - 2026-05-05

### Changed

- Video mode switches now reuse the active frame instead of flashing thumbnails.
- Video resume positions are now captured more reliably when players are recycled.
- Video seeks now wait for pipeline state to settle, reducing glitches.

### Fixed

- Mode-switch placeholders no longer show first-frame thumbnails when resuming playback.

## [0.3.9-rc.4] - 2026-05-05

### Added

- Hardware acceleration settings and D3D12/CUDA capability readouts.
- A zero-copy D3D11 video path for decoder-backed frames.

### Changed

- Video decoding now prefers D3D12, then D3D11, with optional CUDA and a software fallback.
- The FPS overlay now follows the primary monitor's refresh rate.
- Manga video resume positions are now stored by file path across layout changes.

### Fixed

- Video resume seeks no longer glitch on tiny offsets.
- Manga video previews now clear and rebind safely during mode switches.

## [0.3.9-rc.3] - 2026-05-04

### Added

- Manga video previews now autoplay on focus or hover and resume from the last position.

### Changed

- Video sizing in Long Strip and Masonry now uses real source dimensions to avoid reflow.
- Playback state now survives quality refreshes without restarting the video.
- Dimension probes now reuse cached sizes and avoid repeat video probes.
- WebP animation checks now probe less and cache thumbnails more reliably.

### Fixed

- Layouts no longer squash or reflow when video frames are downscaled at low zoom.
- Stale hover previews no longer linger during dense Masonry navigation.

## [0.3.9-rc.2] - 2026-05-03

### Changed

- Version metadata and release notes realigned after the previous release candidate.

## [0.3.9-rc.1] - 2026-05-03

### Changed

- Release workflows now build release binaries before packaging and accept version tags.

## [0.3.8] - 2026-05-02

### Added

- Animated WebP playback with streaming frames.
- GIF and WebP frame-rate overrides via presets and slider controls.
- New `videos_only_navigation` option keeps next/previous within video files.
- Subtitle and audio track labels now account for language and script.
- Audio track switching is now deferred to reduce playback disruption.
- The installer now detects old WiX/MSI installs and uninstalls them before upgrading.
- New manual tagged release workflow with tag guardrails.

### Changed

- Floating drag, zoom, and autosize now preserve your pan and centre intent.
- Video aspect changes and texture handoff are now smoother during transitions.
- Masonry hover previews and scroll-driven playback now recover focus more reliably.
- WebM video thumbnails now handle stale results and fallbacks more safely.
- App config and cache paths now resolve through Windows' standard folders.

### Fixed

- Floating window size no longer jitters or jumps while zooming.
- Track selection and subtitle state now behave during video transitions.
- Upgrading from older WiX/MSI installs no longer leaves duplicate installations.

## [0.3.7] - 2026-04-28

### Added

- Fullscreen breadcrumb bar with back/forward/up navigation and folder history popup.
- Subfolder menus on breadcrumb segments for quick jumps into child folders.
- Cut, copy, and paste for marked files on Windows, with optional unmark after paste.

### Fixed

- Folder lists and views now refresh correctly after paste and delete operations.

## [0.3.6] - 2026-04-23

### Added

- Breadcrumbs now support right-click menus and richer folder navigation entries.
- Folder placeholder tiles now cache preview thumbnails for smoother browsing.
- Masonry now keeps its snapshot, dimensions, and layout across mode switches.
- The metadata cache can now be enabled or disabled in settings.

### Changed

- Startup is faster because directory work is deferred when cached data exists.
- `config.ini` is now normalized automatically during idle time.
- Video frames now reuse GPU textures instead of reallocating them.
- Fewer thumbnails load at once, so heavy folder browsing stays stable.
- Stale dimension probes are now dropped instead of overwriting real sizes.

### Fixed

- Folder placeholder thumbnails now handle pending scans and repeated requests more reliably.
- Windows COM and window handle checks are now safer.
- Breadcrumb and folder preview updates no longer get stuck on stale requests.

## [0.3.5] - 2026-04-19

### Added

- New Windows installer with EULA, product icon, license metadata, and a bundled GStreamer option.
- The installer now registers image and video file associations.

### Changed

- Windows packaging now uses WiX Toolset v7 with a streamlined build.
- Modifier-wheel panning is now normalized for consistent scrolling.

## [0.3.4] - 2026-04-02

### Added

- Shortcut help is now available in a modal, and Open file location is a direct action.
- Video thumbnails and dimensions now work even when GStreamer is not installed.
- Clearer feedback now appears in the UI when video playback is unavailable.

### Changed

- Thumbnail caching and memory limits are now tuned for steadier heavy browsing.
- Masonry mode now preloads on startup.

### Fixed

- Flash artifacts during manga navigation are reduced.
- Revealing files in Explorer now handles quoted and unusual paths better.
- Video placement and error messages now behave better when playback cannot start.

## [0.3.3] - 2026-03-10

### Added

- New `cursor_idle_hide_delay` setting in `config.ini` controls cursor auto-hide timing.

### Changed

- The mouse cursor now hides after 3 seconds idle, staying visible over controls and menus.

## [0.3.2] - 2026-03-10

### Changed

- Copy and cut in Long Strip and Masonry now prefer marked files, then the hovered file.

### Fixed

- Copy and cut no longer act on a stale item while navigating dense layouts.
- Masonry freehand autoscroll now keeps quality and placeholders in sync with the view.

## [0.3.1] - 2026-03-10

### Changed

- Masonry now remembers its scroll position across layout switches and reuses cached tiles more.
- Folder scanning and Masonry scroll tracking are now more consistent during navigation.

## [0.3.0] - 2026-03-09

### Added

- Mark files with a colored border and keyboard shortcuts, with marking in the file menu.
- Flip images and videos horizontally or vertically with shortcuts.
- File actions now include clipboard management and clearing the Windows clipboard.
- Added architecture, contributing, security, and code of conduct documentation.
- Example video links now appear in the README.

### Changed

- The project is now named rust-image-viewer.
- File deletion and clipboard handling are now more reliable.
- Masonry cache handling is smoother when switching modes.

### Fixed

- README and documentation formatting and clarity are improved.

## [0.2.4] - 2026-03-08

### Added

- Flip images and videos with keyboard shortcuts.
- Example video links now appear in the README.

### Changed

- The project is now named rust-image-viewer.
- Masonry cache handling is smoother when switching modes.
- The README is revised for clarity and detail.

### Fixed

- README formatting issues are fixed.

## [0.2.3] - 2026-03-08

### Added

- Images and videos now have their sizes probed and cached, so files open faster.
- Precise rotation steps and animation speed can now be configured, with shortcuts.
- Holding a navigation key now repeats smoothly in Long Strip.
- Fullscreen now remembers zoom and pan across transitions more reliably.
- Added a one-shot fullscreen-fit override for quick opens from strip or Masonry.

### Changed

- Texture sizing, preload logic, and rotation behavior are refined and faster.

### Fixed

- Various stability fixes and under-the-hood improvements.

## [0.2.2] - 2026-03-08

### Added

- New `fullscreen_native_window_transition` setting chooses native animations or instant snaps.
- Masonry and manga now show timing metrics for diagnosing frame spikes.

### Changed

- Masonry and manga performance is overhauled with smarter quality, larger caches, and deferred work.
- Fullscreen and window transitions now use native maximize and restore animations.
- Manga quality now adapts automatically to fit and density instead of manual settings.
- The metadata cache now avoids repeated filesystem probes and first-paint blocks.
- The last file viewed in Solo is now remembered, and placeholders self-heal.

### Fixed

- Blurry tiles, stalled zoom, texture upload churn, scrollbar-edge zoom stalls, and jitter are fixed.

## [0.2.1] - 2026-03-06

### Added

- The current image or video frame now stays visible while the next item loads.

### Fixed

- Next and previous navigation now keeps the current media still until the next is ready.
- Opening a page from Masonry or Long Strip no longer flashes zoomed in before fitting.
- Very tall and very wide images now keep their aspect ratio inside Masonry slots.
- Masonry thumbnails are now sharper for tall and wide images.
- Mouse wheel scrolling is now consistent across views and respects acceleration settings.

## [0.2.0] - 2026-03-06

### Added

- New Masonry mode lays out folders as a dense, scrollable tile grid.
- Hovering a video in Masonry now autoplays it after a configurable delay.
- Folder indexing and metadata caching now speed up navigation.
- Async image and video loading now keep the interface responsive.
- Added a performance baseline benchmark and metrics.

### Changed

- Manga loading and caching are reworked for higher throughput and better reuse.
- GIF and video playback handle frame queueing, seeking, and dimension probing better.
- The default config template moved to `assets/config.ini` with legacy migration.
- Single-instance file handoff is now faster from open to display.

### Fixed

- Masonry stability during rapid navigation, zooming, and layout changes is fixed.
- Fullscreen and title-bar navigation edge cases are fixed.

## [0.1.0] - 2026-02-02

### Added

- Initial public release of Rust Image & Video Viewer for Windows 10/11.
- Borderless floating window with smart initial sizing and drag-and-drop opening.
- Fullscreen mode with `F`, `F12`, or middle-click toggles.
- Auto-hiding top controls and bottom overlays with configurable delays.
- Mouse-wheel zoom, drag panning, and 90° rotation shortcuts.
- Double-click reset or fit behavior, with per-image view state memory.
- Animated GIF playback with timing-aware frames and scrubbing.
- GStreamer video playback with seek, mute, volume, loop, and thumbnails.
- Long Strip folder reading with inertial scrolling and priority preloading.
- Full INI customization for settings, shortcuts, video, and image quality.
- Runtime config stored in `config.ini` under AppData, with legacy migration.
- Single-instance mode can reuse one window when opening new files.
- Supported images: JPEG, PNG, WebP, GIF, BMP, ICO, and TIFF.
- Supported videos: MP4, MKV, WebM, AVI, MOV, WMV, FLV, M4V, 3GP, and OGV.
- CJK filenames are supported in drag and drop and navigation.
