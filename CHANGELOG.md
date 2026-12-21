# Changelog

## [0.5.9] - Unreleased

### Fixed

- **Long Strip keeps its cache across a floating round-trip**: entering solo fullscreen (titlebar, layout button, or a strip page click) now suspends every strip layout's runtime instead of clearing it when the cache was not already resident, so Long Strip pages are no longer re-probed and re-uploaded on return, which used to freeze and flash before the first frame painted. Strip re-entry refreshes the media list only when the current path is missing, the folder changed, or no strip cache was preserved, and skips synchronous dimension priming while the preserved cache carries exact dimensions. A refresh that does clear the cache re-arms the strip-entry placeholder for the incoming solo image/video so the strip never paints a gray gap first, the placeholder counts as renderable only while its texture or video surface exists, and the redundant video/animation resume-map clearing helper is gone.
- **Solo fullscreen survives a floating detour**: a title-bar restore from solo fullscreen (even one opened from a strip) now exits to floating while remembering solo fullscreen, so maximizing again re-enters solo fullscreen instead of forcing the strip layout; the strip return context stays latched for the explicit return path (right-click / layout button). `current_titlebar_return_mode` reports `Fullscreen` for solo fullscreen even when a strip return mode is recorded, and the shortcut fullscreen toggle clears the strip return context only when it leaves fullscreen.

## [0.5.8] - 2026-12-21

### Added

- **Tile play button opacity** (Settings → Appearance → Play button, 0–100%, default 33%): controls how opaque the white play glyph is on video and animated-image placeholders in Long Strip, Masonry, and Gallery. The glyph's alpha is scaled from the percentage, so `0` hides it entirely while the tile's image stays untouched; `100` is fully opaque.
- **Large folder loading overlay in Gallery/Masonry**: jumping into a folder no longer scans its listing on the UI thread. The previous folder stays fully rendered while the scan runs on a worker; after `solo_navigation_loading_delay_ms` (`Navigation loading overlay delay`, default 500 ms) a dimmed full-screen card with a spinner, `Loading folder...`, the folder name, `Scanning images and videos`, and a **Back** button appears. Back (or Esc) cancels the pending jump and leaves the previous folder, list, selection, scroll position, and breadcrumb history exactly as they were; a late scan result is discarded, and a new jump supersedes an older scan's receiver. A cache hit still applies immediately, address-bar file opens keep the synchronous scan so the requested file can be selected in the same call, and a history-arrow jump restores its history index only if the scan finishes on the folder it asked for.
- **Floating zoom trace**: setting `RIV_ZOOM_TRACE=1` in the process environment appends the layered zoom stage's state transitions to `.tmp/zoom-trace/state.log` beside the executable: entry success or its exact failure reason, every settling start (key interrupt, soft interrupt, quiet grace), the uncloak under the stage, each reveal branch with its counters, key-interrupt reveals, and cancels with the phase and pending frame counts. The log holds numeric rectangles, counters and phase names only, never file paths or names.
- **Native drag telemetry under `RIV_DIAG`**: each Windows move loop logs a start line (window style bits, thick-frame/maxbox/caption state, cursor position, post result) and one exit summary (duration, suppressed versus forwarded `WM_WINDOWPOSCHANGED` counts and their per-second rate, every distinct flag combination tagged S/F, and `WM_MOVE` / `WM_SIZE` / `WM_MOUSEMOVE` / `WM_PAINT` / suppressed-paint counts).

### Changed

- **Floating drags use the native Windows move loop**: after the DPI-scaled 4 px deadzone, a primary drag posts `WM_NCLBUTTONDOWN(HTCAPTION)` with the cursor's signed screen coordinates packed into `lParam` (negative multi-monitor coordinates survive) and releases capture, so the compositor moves the window at the display's refresh rate instead of one app frame at a time. During the loop, position-only `WM_WINDOWPOSCHANGED` steps are kept from winit (no full CPU/GPU frame per OS step), and `WM_PAINT`/`WM_ERASEBKGND` are validated away while the window is only being translated; any real `WM_SIZE` resumes normal painting. `WS_THICKFRAME` is filtered out of `WM_STYLECHANGING` so winit cannot put the sizing border (and Aero Snap) back when it rewrites the whole `GWL_STYLE` on show, minimize/restore or DPI changes. The left-button release egui expects is synthesized at the cursor after the loop, including when the post that would have started it failed or the button was already up. The app-managed per-frame drag is gone.
- **Wheel shortcuts accept every Ctrl/Shift/Alt combination**: `alt+scroll_up`, `ctrl+shift+scroll_left`, `ctrl+shift+alt+wheel_down` and the rest now parse, match, capture and round-trip through the preset file. Plain, Ctrl and Shift keep their existing tokens; the rest live in `ScrollWithModifiers(direction, modifiers)`, wheel events are split into all eight modifier buckets per axis, and Capture Input records the full held combination instead of dropping Alt or collapsing Ctrl+Shift.
- **Stash wording and tooltips**: **Delete from Stash** is now **Remove from Stash**, and command-bar tooltips open above their buttons instead of below them (the bar reserves 36 pt at the top so the card fits inside the viewport), keeping their accessible description and label.
- The masonry layout warmup overlay now says `close to continue in Gallery mode` (and its close button's hint likewise).

### Fixed

- **No background flash at startup or close**: image startup now mirrors video startup. The window is created hidden and DWM-cloaked until the decoded image has an uploaded texture and a settled layout (the texture is uploaded in the frame loop while drawing is skipped, and a 2 s fallback keeps a slow or corrupt decode from staying invisible); `show_window_if_ready` then places it synchronously at the decoded size. Closing hides and flushes every top-level window this process's UI thread owns (viewer, Stash, Settings, dialogs, metadata viewer, ghost and zoom stage) at the compositor, then sets `should_exit` and discards media and textures, so teardown frames never reach the screen.
- **Fullscreen and maximize transitions are covered in every mode**: floating↔fullscreen toggles (solo, Long Strip, Masonry, Gallery, titlebar reentry and empty views), native maximize/restore, cross-monitor chord hops and DPI changes, and deferred floating resizes all use one covered-transition pipeline. The app prepares an opaque cover from its last presented frame before the placement is posted (`WM_PLACE_RECT` applies the rectangle after that frame is presented), falls back to a solid background cover when no screenshot arrived, and DWM-cloaks the main window only after the cover is on screen and flushed. A tracker counts only frames that are final for the new layout and whose live rectangle matches the target within 2 px; after two such frames it uncloaks under the still-covering ghost, flushes, and hides the ghost one painted frame (50 ms fallback) later. A 250 ms cap and a generation-tagged safety timer guarantee a reveal even if the app stalls, and rapid retargeting (spamming Win+Shift+Left/Right) keeps the cover up under a new generation so a stale timer can never hide a newer cover. Native maximize/restore run behind the same cover through a posted `WM_NATIVE_WINDOW_STATE`, parking a straddling window on its display before maximizing and landing a restore on the anchor rectangle instead of an async `OuterPosition` reassert.
- **Layout switches wait until the window reaches their target**: the fullscreen fit or floating fit is deferred while the window moves between floating and fullscreen, so a small floating picture is never painted inside the still-fullscreen window (or a fullscreen-sized frame inside the shrinking one). Readiness checks the actual target rectangle (the work area when natively maximized, the work area for windowed fullscreen with a visible taskbar, the whole display otherwise) and the outer window rectangle, not just the viewport size, so a same-resolution second monitor is told apart; a 120 ms timeout is the bounded fallback for both waits. A double-click zoom reset in floating is deferred the same way: the old zoom and pan stay frozen until the content rectangle reaches the target size, then the fit is applied without a resize. The floating view snapshot (centre, exact zoom/offset/lock/cap) is restored on a non-reset exit once the window reaches its target, and a maximize restore keeps its anchor when the titlebar restore arms a floating refit.
- **The transition cover is the right frame for the right rectangle**: transition screenshots are generation-tagged and validated against both rectangle and frame size, an in-flight request is kept across wait frames (up to six) instead of being replaced each frame, a late frame can never be promoted after the wait timed out, and a failed `StretchBlt` refuses to store a blank cover. A Fullscreen → Floating cover crops the solo media quad (edges rounded inward and clamped to the frame) and aspect-fills it into the floating target, centre-cropped to the target aspect, so fullscreen background bars never enter the cover and the floating rectangle is filled edge to edge with media pixels. The wait frame keeps the pending layout frozen, so the screenshot matches the frame it was cropped from.
- **Cross-monitor Win+Shift+Arrow lands once, at its final rectangle**: `WM_DPICHANGED` now computes the one final target before winit handles it (the chord anchor's display for a floating move, the destination display for fullscreen, the zoom settle target during a zoom session), forces every nested placement to that rectangle, restores the pre-change physical size, and keeps the destination hidden until a fitted frame paints. The shell's own chord placement is rewritten in `WM_WINDOWPOSCHANGING` to the neighbour position, so the visible jump into a seam corner never happens, and the maximize target is pinned to the window's display outside a chord (left to the shell during one, so a carried maximized window can land on the new display). The chord watcher re-asserts a carried position if a geometry pass puts the window back, and rapid right/left presses retarget the cover without stealing startup, exit or zoom-stage ownership.
- **Fullscreen → floating returns to the floating view you left**: entering fullscreen snapshots the `#1` floating window's physical outer centre, inner size, pixels-per-point and exact view (zoom, target, velocity, offset, inside-window lock, size cap). A non-reset exit places the window centred on that physical centre and restores the view only once the content rectangle reaches the target (or the timeout), instead of painting the fullscreen camera or a stale corner; snapshots are rescaled if the DPI changed while fullscreen, and a freshly carried floating view takes precedence over a stale per-image fullscreen entry.
- **Strip fullscreen transitions stabilize**: a Strip → Floating exit keeps its fullscreen-fit frame while the window shrinks and lands on the snapshot's outer centre; downscaled full-page placeholders are built for tiled strip entries (capped on the longest side); a cloak frame only counts as ready when the strip has renderable content (a visible uploaded slot, a folder/unloadable/playback-blocked card, or a matching video surface), never over a gray placeholder; the masonry layout cache is keyed by Gallery versus Masonry so a preserved layout from the other kind is rebuilt, and layout clicks are guarded. A deferred strip-exit placement survives only the same-item async completion it was armed for: an explicit load or a zoom toggle supersedes it (and clears the strip-exit placeholder dimensions). Titlebar strip restore keeps the fullscreen layout wait bounded by the 120 ms timeout, preserves queued display refits across the restore, keeps strip-exit placeholder dimensions, fullscreen fit bounds and the snapshot centre across same-item dimension updates, and never leaves a stale armed wait repainting forever.
- **Solo retained placeholders no longer mutate cached textures**: an image upload allocates a fresh texture whenever the slot is the retained placeholder, a streamed-frame sentinel, or a handle shared with the solo texture cache; a cached handle whose GPU size no longer matches its recorded dimensions is evicted; clearing the retained placeholder on streamed-animation resume requests layout; LOD refresh is skipped while the placeholder supplies display dimensions; and the placeholder's dimensions drive drawing, hit-testing and the mode-switch camera while it is visible. A still frame that completes while the placeholder is on screen keeps it until `update_texture` uploads the new frame, so a same-frame Next/Prev still captures the visible view, and view state is never saved under an incoming path while a placeholder or empty pending load owns the camera.
- **Floating zoom travel keeps painting the frozen media**: instead of clear-only frames, the frozen solo media is painted at the frozen zoom/offset/flip during `Travelling`, so both flip-discard backbuffers hold the picture if DWM exposes the cloaked window during a cloak/MPO/G-Sync transition. Reveals are gated on live client size, renderable media and painted frames with the existing settle timeouts; deterministically downscaled solo textures are accepted (exact match first), frozen video paint falls back to the existing `video_texture`, and viewer popups/tooltips keep neutral dark surfaces instead of the canvas background. The zoom stage ignores `WM_DPICHANGED` (its rectangles are physical pixels) and has DWM transitions disabled, a `WM_DPICHANGED` triggered by the settle preserves the zoom's target rectangle instead of a stale chord target, and cancelling a zoom while the main window is cloaked waits for DWM to compose the uncloaked window before removing the stage (skipped on exit and minimize, where the OS is about to hide it anyway).
- **`background_rgb` no longer leaks into the hamburger menu and other dark-mode popups**: the startup dark-theme visuals copied the viewer canvas background into egui's `window_fill`/`panel_fill`, which egui uses for default-framed popups, menus, and tooltips — so a red background turned the title-bar menu, breadcrumb popups, video FPS list, and tooltips red in dark mode (and only after a restart, since the visuals were installed once at launch). The canvas colour is now painted only by the viewer `CentralPanel` and the window clear colour, and both theme visual sets keep their neutral surfaces.
- **A reopened parked viewer reveals only on a matching frame**: a viewer closed while the Settings or Stash window stayed open is parked off-screen, and reopening it now places it at the remembered physical rectangle *before* any point-based viewport command (those convert with the scale of the display it was parked on), then re-asserts that rectangle for a few frames because the move crosses displays and the OS answers with a DPI adjustment. If the window is still DWM-cloaked when it is unparked, the startup reveal state is armed against the target rectangle (physical client size, timeout fallback), so the stale parked swapchain frame is never shown. Any parked reveal left from an earlier reopen is cleared before parking again, and queued placements or an in-flight covered transition are cancelled so nothing drags the parked window back on screen.
- **Floating resize and side windows**: a manual floating resize converts the cursor delta from physical pixels to points and builds one physical outer rectangle anchored to the opposite edge from the drag's start rectangle, so repeated frames cannot drift across DPI scales, and it is refused while natively maximized (writing `InnerSize`/`OuterPosition` there restores the window as a side effect). Stash and Settings restore their normal rectangle first and maximize only afterwards, never writing a rectangle after maximizing, which kept the maximized frame fighting the placement.

## [0.5.7] - 2026-12-19

### Added

- **Seamless next/previous loading in Floating and Solo Fullscreen**: the previous image stays on screen and a playing video keeps playing while the next/previous file loads; it swaps in the moment the next file is ready. Only after `solo_navigation_loading_delay_ms` (Settings → Appearance → Overlays, default 500 ms) does a subtle translucent spinner + `Loading next image...` / `Loading next video...` overlay appear over the previous frame, without replacing it with a black background. `solo_navigation_loading_overlay_opacity` (same card, 0–100%, default 33%) controls how transparent the overlay's scrim and pill are; 100% is the full-strength overlay, and the spinner and text stay opaque.
- **Wheel scroll tuning** (Settings → Zoom & Scroll → Wheel scroll): per-axis controls for the vertical (scroll up/down) and horizontal (scroll left/right) wheel — power multiplier, per-event max steps, trackpad points per tick — plus **Flip scroll up / scroll down** and **Flip scroll left / scroll right** toggles. The flips only reverse how the app interprets wheel input (physical up behaves as down, left as right); mouse and Windows settings are untouched.
- **Container keyframe indices for video seeks**: Matroska `Cues` (reached through a `SeekHead` hop, video-track cue times scaled to nanoseconds) and MP4 `stss` sync samples (mapped through track edits) are parsed once when a player opens, so accurate seeks can start from the exact preceding keyframe instead of the demuxer's guess. Unsupported or unreadable containers fail soft to an empty index, and a decoder-fallback retry reuses the parsed index instead of reading the file again.

### Changed

- **Capture Input button on shortcut rows**: every shortcut/key/modifier row in Settings → Shortcuts now has a scan-square button to the right of its text field that opens the same **Capture Input** modal as the row's right-click menu.
- **Shortcut coverage in Settings → Shortcuts**: hardcoded shortcuts now have proper rows and defaults — `reset_zoom`, new `manga_reset_zoom` / `masonry_reset_zoom` (double-click reset now goes through these bindings; default `mouse_left_double`), `first_image` / `last_image` (Home/End), `undo_file_action` / `redo_file_action` (Ctrl+Z/Y), the **Stash** navigation/page/jump/open/remove/delete/select/clear/copy/cut rows, and the **Marked files** copy/cut/paste/delete rows. `video_play_pause` now shows its default `space`.
- **Multi-modifier rows capture full chords**: `Toggle mark file modifier` (and the Long Strip / Masonry equivalents) now records combinations such as `ctrl+shift` or `ctrl+alt` even when the modifier keys are released one at a time, instead of collapsing to whichever key is released last.
- **Pan shortcuts split by direction**: Settings → Shortcuts now has separate Pan up/down/left/right rows in Floating+Fullscreen, Long Strip, and Masonry (plus new `pan_left`/`pan_right`, `manga_pan_left`/`manga_pan_right`, and `masonry_pan_left`/`masonry_pan_right` preset keys), while the existing Pan rows keep only mouse-drag panning. Defaults preserve the old wheel feel (Ctrl+wheel vertical, Shift+wheel horizontal, named by viewport direction). Legacy single-list `pan`/`manga_pan`/`masonry_pan` preset values migrate on load into the drag and directional rows unless the new keys are already customized.
- **Legacy no-GStreamer installer renamed**: releases from 0.5.7 ship it as `rust-image-viewer_<version>_x64-setup-legacy-no-gstreamer.exe` (was `-setup-no-gstreamer-legacy.exe`), so the legacy installers sort together. Older releases keep the old name; the in-app updater falls back to it for this variant.
- **Numpad keys are separate shortcuts**: numpad digits, Enter, decimal/comma/equal and arithmetic keys now capture and match separately from the main-keyboard keys egui merges them with (`numpad0`–`numpad9`, `numpad_enter`, `numpad_add`, `numpad_subtract`, `numpad_multiply`, `numpad_divide`, `numpad_decimal`, `numpad_comma`, `numpad_equal`), including the numpad's NumLock-off navigation keys.
- **Capture Input for shortcuts**: right-clicking a shortcut row in Settings → Shortcuts now offers **Capture Input** (and **Reset to Default**, which alone shows the value it restores), opening a modal that dims the dialog behind it and states whether the row accepts only a single key, a modifier combination, or full key/mouse/wheel combinations. Its hint text updates live while modifiers, a key chord, or a click sequence is held, and it waits for any key, wheel movement — including horizontal scroll (`scroll_left`/`scroll_right`, also with `ctrl+`/`shift+`) and macro keys `f13`–`f24` — or a click inside its big **Mouse Area**. Left, right, and middle clicks there capture as single, double, or triple clicks (`mouse_left_double`, `mouse_middle_triple`, …) with any held Ctrl/Shift/Alt combination folded in (`ctrl+mouse_left`, `shift+mouse_middle_triple`, `ctrl+shift+alt+mouse4`; the click sequence only extends while the same modifiers stay held): a 300 ms / 6 px settling window keeps single/double/triple distinct (single and double lock in after the delay, triple locks in on the third click), and clicks outside the Mouse Area never count. Mouse bindings with modifiers round-trip through the preset file like key chords, and plain mouse bindings fire only with no Ctrl/Shift/Alt held, matching key bindings. After capturing, the modal stays open showing the binding with Lucide check / rotate-ccw / x icon buttons (the modal's own controls never count as capture); check appends it to binding-list rows and replaces it on single-binding rows, rotate-ccw clears the capture and waits for a new input, and x discards. Numpad keys are captured separately from normal keys. While ctrl/shift/alt are held the modal keeps recording; modifier key presses never lock in a binding and the capture completes only after every held modifier is released, so full combinations such as `ctrl+shift+a` and `ctrl+shift+alt+f3` work on key and binding rows. Toggle-mark modifier rows record combinations such as `ctrl+shift` when you release the held keys.

### Fixed

- **Video seeks land on the requested frame**: accurate seeks now run as a PAUSED decode-through seek instead of a plain flushing seek — pause, arm a downstream gate on the sink-bin ghost pads, flush-seek to the preceding keyframe (or let the demuxer snap when the container has no index), drop pre-target video/audio buffers, rewrite the first segment so the target starts immediately, and resume if playback was active. A shared seek generation bumped on enqueue (seek, restart, track switches, drop) aborts an in-flight seek so rapid drag bursts coalesce, sync and track-reload seeks go through the same gate, a superseded seek's pending resume is restored, and keyframe drag previews seek the indexed keyframe directly (the demuxer's `KEY_UNIT` snap could start mid-GOP on open-GOP Matroska).
- **Interlaced MPEG-2 (DVD) video deinterlaces correctly**: `avdec_mpeg2video` now outranks the hardware MPEG-2 decoders (D3D12/D3D11/NVDEC stay at lower positive ranks as fallbacks), because the hardware ones output blocky combing and drop the `INTERLACED|TFF` buffer flags the deinterlacer needs. playbin's `deinterlace` element is configured with `yadif`, `mode=auto` and `fields=top`: progressive streams pass through bit-exact, interlaced ones get 1:1 output cadence instead of doubled frames.
- **Floating window navigation keeps its centre and shape**: a next/previous swap that changes the client size now resizes around the window's centre instead of anchoring the new size at the old top-left corner, and the one frame that changes size is painted media-only for the new rectangle with the native placement written before Present, so the compositor's scale lands on the media's own aspect instead of stretching the old surface. The window may also overhang any screen edge (it is only pulled back when it lies entirely outside the work area), so it stays reachable without being forced fully on-screen.
- **A second launch brings a minimized viewer back**: forwarded file requests are polled from `App::logic` instead of the frame loop, because eframe skips `App::ui` while the root viewport is minimized or occluded, and the viewer is un-minimized and focused before the file loads (focus is a no-op while minimized, so the restore is sent first).
- **Solo zoom LOD refreshes no longer flash the loading overlay**: background zoom-level refresh loads are silent and excluded from the pending overlay, like the silent video upgrade, so only a foreground open or next/previous navigation can show `Loading ...`.
- **Legacy preset bindings migrate on every load path**: loading a preset file or a legacy `config.ini` now runs all binding migrations (fullscreen toggle, modifier-wheel defaults, pan rows, `reset_zoom`) instead of only some entry points. The `reset_zoom` upgrade adds `mouse_left_double` to whatever is bound rather than overwriting a custom binding, and only runs when the new `manga_reset_zoom`/`masonry_reset_zoom` keys are absent, so a new-format preset with `reset_zoom =` deliberately empty stays unbound.
- **Horizontal wheel behaves like vertical wheel**: `scroll_left`/`scroll_right` (and their ctrl/shift variants) now use the same normalization, modifier split, one-detent-per-tick handling, and action bindings as `scroll_up`/`scroll_down` across solo zoom/pan and Long Strip/Masonry scroll, pan, and zoom.
- **Double/triple-click selection in text fields**: double-clicking now selects the word (`shift` in `shift+scroll_down`) and triple-clicking selects the whole line, matching Notepad without egui's triple-click line selection flashing back to the word.
- **Capture Input opening click can no longer bind itself**: mouse clicks are ignored for a short 250 ms grace window after the capture modal opens, so the row-menu click that chose **Capture Input** never counts as a Mouse Area click when the cursor lands over it; the Mouse Area's text also mirrors the live/captured status above it instead of disappearing.
- **No stray shortcuts while capturing a binding**: with the Settings → Shortcuts **Capture Input** modal armed, every other app shortcut is disabled — viewer key/mouse/wheel bindings, drag-pan/zoom gestures, Stash navigation, dialog/update Esc/Enter, and the Settings dialog's own Escape/`Ctrl+F` — and the dialog behind the modal ignores input, so the chord being recorded cannot also trigger an action.
- **`Ctrl+Q` no longer closes the app**: egui's undocumented built-in quit shortcut (`Cmd/Ctrl+Q`) and its `Ctrl+Plus`/`Ctrl+Minus`/`Ctrl+0` UI-zoom shortcuts are turned off. They were egui defaults, not Windows shortcuts; Exit remains the configurable `exit` action binding (`ctrl+w`, `escape` by default), and `ctrl+q` can now be captured and bound like any other shortcut.
- **Wheel navigation no longer skips files**: discrete actions bound to the scroll wheel in solo/floating use (such as next/previous file) fired once per frame for egui's whole ~13-frame smooth-scroll tail, so one notch could jump 5–10+ files. They now accumulate raw wheel steps and fire exactly once per physical notch — one detent click moves exactly one file, while fast spinning still navigates proportionally fast.
- **Next/previous navigation works immediately after opening a file (Floating and Solo Fullscreen)**: the directory listing now always starts on open instead of being deferred, queued next/previous/first/last presses replay when the initial scan resolves instead of wrapping onto the open file, and the reactive loop keeps polling while a scan or solo probe is in flight so results never wait for input. Solo lookback/lookfront preloading now runs in Floating too with the same symmetric window as Fullscreen, requests both immediate neighbors first, pipelines dimension probes into image probes instead of dropping them, and keeps momentum in Floating — so the first next/previous press swaps synchronously from the decoded cache and a ready GPU texture.
- **Volume thumb follows the cursor immediately when dragged**: the volume sliders gated on egui's `dragged()`, which is withheld until the pointer moves ~6 px or is held ~0.8 s, so the thumb sat still then jumped to catch up (clicking the bar was instant because `clicked()` has no such gate). The sliders now apply the pointer position on button-down — like the seekbars already did — before painting, in both Solo and manga video controls.

## [0.5.6] - 2026-12-10

### Added

- **Animated PNG (APNG) playback**: `.png` files with an `acTL` animation play in Solo, Long Strip, Masonry and thumbnails — first frame instantly, the rest streamed in the background, with spec blend/dispose compositing and poster frames skipped. Static PNGs decode as before.
- **Live animation handoff to Solo**: opening a playing strip/masonry GIF, APNG or WebP in Solo transfers its decoded frames and stream untouched and continues at the parked frame; a background Solo-resolution upgrade swaps in behind playback once it covers the playhead.
- **`anim_hover_delay_ms`** (Settings → Performance → Animation, 0–2000 ms, default 0): delays preparing a hovered/centered animated tile until focus has been stable that long, so tiles merely passed over while scrolling never decode. `0` stays instant, including mid-scroll; the tile shows the loading spinner during the wait.
- **Masonry warmup controls**: the layout warmup modal gains minimize (warmup keeps running in the background) and close (continue in Gallery) controls; probed progress is kept and warmup resumes where it left off.

### Changed

- **Large GIFs stream instead of stalling**: GIFs now show their first frame instantly (frame counting is a block walk, no LZW decode just to read delays) and decode the rest on a background worker, so seeking is a plain frame swap. Full decode now covers up to a 1 GiB estimated size; past that, the 72-frame window prefetches its next window in the background instead of re-decoding on the UI thread.
- **Strip scrolling no longer stutters on animated images**: focused GIF/APNG/WebP tiles prepare on a worker like videos (thumbnail until ready), losing focus parks the animation at its current frame instead of resetting it, and refocusing, entering Solo and returning from Solo all resume at that frame — a Solo pause no longer freezes strip placeholders, and handoffs hold the placeholder instead of flashing frame 0. Parking also happens at every drop point (far jumps, cache clears), so Home/End no longer loses the frame.
- **Animation and video starts are instant on mouse scroll**: wheel/cursor focus starts preparation, load, resume seek and play immediately; only a physically held keyboard scroll key delays them until release (video heavy-work deferrals keep their navigation guard).
- **Metadata cache eviction is byte-based**: the 80,000-entry cap is gone — the `metadata_cache_max_size_mb` budget (default 1024 MiB) now evicts oldest-written records first, and older record shapes migrate in place on open instead of wiping the cache.
- **Final-build scripts stop a running copy** before linking, instead of `build.rs` — so `cargo test --release` no longer kills a running app.

### Fixed

- **Video seekbar thumb no longer flashes to 0 after a seek**: position queries now serve the committed seek target while the pipeline flushes and prerolls (until a real query lands near it, or 2.5 s pass), in both Solo and manga.
- **Space pauses animated images in Solo**: the priority play/pause shortcut now toggles GIF/WebP/APNG playback (including one still streaming its first frame) instead of marking the file; still images keep Space-to-mark.
- **Menus stay above the seekbar**: while the bottom seekbar is visible, file and chrome-text menus are constrained to the area above it instead of sliding underneath when clicked near the bottom edge.
- **Loading spinner takes priority on tiles**: it now also covers tiles waiting on async animation preparation, and play glyphs yield while it is painted.
- **Off toggles are visible in dark mode**: the off track now contrasts with the card it sits on, with a distinct hover fill in both themes.
- **Animated-image transport button** now uses the same play/pause icon as the video controls.

## [0.5.5] - 2026-12-10

### Added

- **Image metadata, applied to the picture** (Settings → Image → Apply Metadata, all live): EXIF is on by default and applies orientation, rotation and flip in every mode; IPTC, XMP (with its orientation and Camera Raw/Lightroom crop and tonal-adjustment sub-toggles), C2PA claims, ICC-to-sRGB colour conversion and MakerNotes orientation are opt-in. Disabled standards are never parsed, and toggling one reloads the views without restarting.
- **View Metadata window**: both file menus gain **View Metadata** for images carrying metadata under the current toggles — a detached window grouping the present standards in cards (container, raw vs display size, active transforms) with a copyable full report.
- **Customizable subtitle appearance** (Settings → Video → Subtitles, with a live preview): font, size, text and background colour and opacity, bold/italic/underline, shadow or outline edge, and bottom margin, applying to sidecar and embedded tracks in Solo and grid tiles.

- **Exact .ASS subtitle rendering** (Settings → Video → Subtitles, on by default): ASS/SSA subtitles, both external `.ass`/`.ssa` files and embedded MKV tracks with their font attachments, can be drawn by libass through a standalone `assrender` micro-pipeline, so their own styles, positioning and karaoke effects are exact. The main playback pipeline is untouched (`PLAY_FLAG_TEXT` stays off: zero-copy D3D12 output, clock sync and instant track switching keep working), the canvas is capped at 1920 px on the longer edge, embedded fonts are injected as tag attachments (Attachments at the end of an MKV are reached through `SeekHead` before the first cluster), and any failure falls back to the normal subtitle overlay instead of stalling the video. SRT/VTT subtitles are unaffected.

- **Camera RAW viewing**: 40 camera RAW extensions (`.cr2`, `.cr3`, `.nef`, `.arw`, `.dng`, `.raf`, `.rw2`, `.orf` and 32 more — full list in the README formats table) now index, browse, and decode full-frame through Windows WIC in every mode; grid tiles use the embedded preview, and a format with no codec installed still falls back to that preview. Full RAW decoding requires the Microsoft Raw Image Extension from the Microsoft Store (or the camera maker's codec).

- **Re-offer the default app from Settings**: the Files tab gains a **Default app** card whose **Set as default app** button re-runs the installer's file-association registration for the running exe — all supported image, video and camera RAW types (60) — handy after moving the portable exe or choosing another app by mistake. The installer now registers camera RAW types too.

### Changed

- **Faster solo, zoom and grid rendering**: dimensions now come from RAM or the metadata cache instead of stat/WIC probes on the UI thread, failed decodes are memoized, decode and solo caches are larger, large stills minify through mipmaps instead of the expensive Lanczos kernel, floating zoom reuses a cached proxy and pure pans skip resampling, and manga dimension probes are deduplicated per file.

### Fixed

- **Subtitle and audio track switching actually works**: the best external sidecar auto-attaches on open, embedded text tracks are extracted sparsely and switched in memory on the frame clock, and Off, volume and your picks survive pipeline swaps — instead of a switch silently stopping subtitle rendering for the rest of the file.
- **Menus in small windows**: file menus now scroll only when the window itself has no room for them.
- **Launching with a camera RAW file no longer crashes before the window exists**: the startup dimension probe ran the WIC RAW path on the main thread, which initializes COM as multithreaded and caches that per thread, so winit's `OleInitialize` (STA) failed with `RPC_E_CHANGED_MODE` and the app died. The probe now runs on a scoped worker thread whose COM is dropped when it exits, and a panicked probe reads as unknown dimensions instead of taking the app down.
- **Settings toggle labels no longer elide beside empty space**: on a narrow dialog every row reserved the full controls minimum width, so a 40 pt toggle still truncated its label while the space sat empty next to it. A toggle row now reserves only what the toggle needs, and sub-toggles are indented one tab stop without shrinking the label slot, so "Orientation" and "Adjustments" stay whole.

## [0.5.4] - 2026-12-07

### Changed

- **Solo video upgrade without a stutter**: a Masonry or Gallery tile opened in Solo keeps its tile-scaled LQ pipeline playing while a full-resolution HQ pipeline warms off screen, then swaps picture and audio in a single frame. The UI publishes the live LQ playhead into `SoloVideoUpgradeSync` and the worker prerolls HQ paused, muted and `0.75` s ahead of it, so a 4K pipeline that takes seconds to build still lands ahead of LQ; HQ is never seeked on the UI thread — it is only started, once the lead is down to `45` ms — and is swapped in only after it has proven live motion, sits within `0.18` s of LQ and is not buffering. A paused LQ swaps on a matching frame, a lead that would run past the end waits at the loop start for LQ to wrap there, and a user seek re-prepares HQ on the worker. An upgrade that cannot be installed leaves the view on LQ instead of installing a paused player: leaving Solo, navigating away, a wedged or errored HQ, no live frame within `3.5` s, end of stream on a non-looping video, or three failed re-seeks all discard it. The warmed GPU surface moves onto the Solo key with a re-upload fallback, and a seek-time `BUFFERING` message can no longer pause a pipeline that just went live.
- **An update comes back on the file you had open**: the copy the installer restarts is started with the media that was on screen, so updating no longer drops the viewer back to an empty window. `run_installer` passes the path raw as `/R="<path>"` — only the value is quoted, because the installer's `${GetOptions}` ignores an option that sits inside a quoted argument — and `.onInstSuccess` in `packaging/nsis/installer.nsi` hands that value to the new exe as its path argument. A bare `/R` still restarts with no path. Layout, zoom and folder position are not carried: the relaunched copy opens the file the way any single-file launch does, from the user's settings.

### Fixed

- **Title-bar update chip**: the pill was a fixed `136` pt wide whatever its label said, so the right of the text was empty, and it was laid out inside the button cluster's inset rect, which left it below the bar's middle with more room above than below. It is now measured from its own label — the dot, its gap and the same `11` pt inset on both ends — centred on the title bar rather than on the cluster, and its glyphs are centred on the status dot instead of on the text box's descender space.

## [0.5.3] - 2026-12-06

### Fixed

- **Legacy `config.ini` migration & `state.ini` preservation**: `build.rs` no longer copies the deprecated `assets/config.ini` beside the executable on every build, and `Config::load` no longer re-migrates an exe-adjacent `config.ini` on every launch (which previously wiped `state.ini` — resetting mute/volume memory, breadcrumb bar visibility, update-check cooldown, and active preset). Legacy migration now checks AppData first, only reads an exe-adjacent `config.ini` once on a fresh install before `presets/user.ini` and `state.ini` exist, bails out safely without deleting unreadable files, writes non-clobbering `presets/legacy*.ini` if `user.ini` already exists, strips UTF-8 BOMs, and guards non-finite `volume_state` values.
- **`default_volume` fixed numeric levels**: selecting **Fixed level** in Settings → Video now switches to a valid numeric level with a `0.00–1.00` control instead of failing with `'number' is not a volume`. Preset parsing and rendering now preserve fractional values (e.g. `0.3`, `0.35`, `0.7`) without rounding to `0` or `1`, and `selected_preset_modified` no longer stays stuck on `Modified`.
- **Settings UI preset lifecycle & live-apply**: creating a preset now activates it immediately (`active_preset` + `state.ini`) instead of silently dropping edits or overwriting the previous preset; loading a preset resets omitted keys to clean defaults (preserving runtime `state_*`) instead of leaking previous preset values onto disk; deleting the active preset now loads the fallback preset cleanly. `fullscreen_mode` now re-applies live via `AppConsequence` across preset loads and resets, debounced slider edits flush on app exit/drop, Masonry HUD column changes sync into an open Settings window, and invalid shortcut tokens in `BindingList` fields report an error instead of silently unbinding.
- **Cross-setting & alias precedence in presets and legacy `config.ini`**: `apply_values` and `Config::parse_ini` now defer cross-setting guards until all keys are parsed so `masonry_items_per_row > 10` survives restarts when `masonry_items_per_row_max` is raised. Removed the 15 duplicate `gallery_*` rows from `SETTINGS` (retaining `gallery_*` as deprecated read/rewrite aliases where customized `masonry_*` takes precedence), added `reset_zoom` to `SETTINGS`, enabled legacy `from_str`/`parse_bool` enum aliases in `set_text`, grouped preset rendering/rewriting into unique canonical sections without duplicate headers, and stripped UTF-8 BOMs in preset readers.
- **Legacy `assets/config.ini` & docs**: routed `update_check_interval_hours`, `copy_path_separator`, and `masonry_items_per_row_max` in `INI_ALIASES`; commented out redundant `background_r/g/b` (which clobbered `background_rgb`) and duplicate `gallery_*` lines; added `show_loading_spinners` and `video_alpha_opaque_fallback`; and synced `docs/configuration.md`, `docs/shortcuts.md`, and `ARCHITECTURE.md` with the current preset system and all 136 settings.
- An anamorphic video whose dimension record was written before the pixel-aspect-ratio/rotation-aware probes no longer keeps a square tile and a squashed hover preview. `metadata_cache` dimension records now carry the epoch that wrote them (`DIMENSION_RECORD_EPOCH`; a pre-epoch record decodes as epoch 0), and a **video** dimension from below that epoch is treated as a miss instead of trusted, so the clip is re-probed once on the next folder open and its tile, thumbnail fit and hover player all take the displayed size — a coded `1080x1080` clip with a `9:16` pixel aspect ratio is laid out `1080x1920` instead of a square tile with side bars around a portrait poster. Image dimensions were never affected, keep their records, and the corrected video record is written with the current epoch so it is only paid for once.
- **Deep-scroll settle in Long Strip, Masonry and Gallery**: past roughly 65,000 px of scroll, one `f32` step is coarser than the 0.05 px settle epsilon, so the wheel spring froze one step short of its target and reported itself active forever — tiles stayed pinned at navigation resolution while quality refine and dimension flushes were deferred. Wheel-spring and inertial-lerp integration now run in `f64` (the exact position is carried in `manga_scroll_exact_offset` and cleared on stop and on settle, so a `0.01`-friction glide settles at any depth), and a resident paused Solo video player no longer takes the repaint slot away from the manga settle, spinner and demand wakes.

## [0.5.2] - 2026-12-06

### Added

- **Seamless video handoff between the grid/strip and Solo**: opening a playing tile in Solo no longer restarts it. Long Strip hands its live player over, Masonry and Gallery hand over the tile's last frame instead of a grey placeholder, and position, mute and volume survive in both directions — leaving Solo hands the player back to the strip tile it came from. Solo then upgrades a tile-sized preview to full resolution silently in the background: playback continues while the new pipeline seeks back to the same position, zoom is rescaled for the new dimensions, and the frame already on screen stays until the first full-resolution one arrives.
- **Right-click `Copy` on the chrome text**: the title bar's file name opens a menu with `Copy`, `Copy Path` and `Open Path`; the metadata segments (resolution, file size, zoom, position, `VIDEO`) copy their own text; and a breadcrumb crumb offers `Copy Path` / `Open Path` for its folder on right-click instead of jumping to it, while left-click still navigates. `Copy` takes the selected text — a drag copies the characters between press and release (across segments or inside one), a double-click the word under the pointer, a triple-click the whole segment — and falls back to the segment's whole text when nothing is selected. The title bar's text is deliberately not egui-selectable any more: the bar paints its own highlight from the character ranges it keeps, so there is exactly one highlight, it looks the same while dragging, after release and while the menu is open, and its extent matches the copied characters. The menu opens below the bar it belongs to and closes on the next click, right-click, wheel turn or keypress (the click that opened it never counts). `Copy Path` writes `Photos/Trips/Harbor.jpg` by default; the new `copy_path_separator` setting (**Clipboard** in Settings → Files) switches it to the native `Photos\Trips\Harbor.jpg`.
- `update_check_interval_hours` (**Updates** card in Settings → General, 1-720 hours, default **6**): how often the app asks GitHub for a newer release. 720 hours is 30 days.
- **Check for updates now** in the **Updates** card: a manual check that ignores the interval, restarts it, and reports the result in the dialog's status line (a version number, "newest version", or a failed connection).

### Changed

- Video thumbnails and live playback now agree on colour: NV12 first frames are converted with the exact BT.601/BT.709/BT.2020 matrix the GPU shaders use instead of GStreamer's CPU `videoconvert`, the HD heuristic is read from the pre-scale dimensions so downscaling never demotes an untagged HD stream to BT.601, limited-range (16-235) frames are expanded the same way in both paths, and `colorimetry=sRGB` is no longer forced on the RGBA caps. A BT.709 clip no longer darkens in its thumbnail or when it starts playing.
- First-frame extraction applies container rotation and non-square pixel aspect ratios, and downscales before the conversion step, so a rotated phone clip's thumbnail is the clip's own shape and a 4K thumbnail costs a fraction of the CPU work.
- Tile video previews take the zero-copy D3D12/D3D11 path at the tile's scaled size as well as at native resolution, and the appsink no longer enables `qos`, which had let a preview drop frames behind its own clock.
- Software `avdec_*` decoders stay at marginal rank (64) instead of `NONE` while hardware decode is preferred, so first-frame extraction (`force-sw-decoders`) can still autoplug them: HEVC/H.265 thumbnails now come from the software decoder instead of falling through to the Windows shell thumbnailer.
- Manga previews repaint at the same high-refresh cadence (7 ms) in Masonry and Gallery as in Long Strip, so 60/120/144 fps tiles no longer skip frames there.
- `RIV_DIAG` now traces video-thumbnail and hover-playback decisions (which source answered, preroll and seek timing, frames delivered and imported, why a tile was blocked) through a new lazy `trace_lazy` writer that costs a disabled session nothing.
- Update checks are no longer made on every launch. The time of the last check is kept in `state.ini` (`last_update_check_unix`), so relaunching inside the interval asks GitHub nothing; the check itself now also uses the user's interval instead of a fixed six hours.

### Fixed

- Switching mode no longer pops the bottom overlays. Opening Solo Fullscreen from Gallery, Masonry or Long Strip, switching between those three layouts, and restoring a layout from the title bar all touched the bottom-overlay timer, and a video finishing its load in Solo Fullscreen forced the seekbar open, so the seekbar and the `Gallery` / `Masonry` / `Long Strip` stack appeared although the pointer never went near the bottom of the window. A mode switch now records the pointer position that triggered it and keeps the overlays down until the pointer actually leaves that spot, and a video load no longer opens the seekbar by itself.
- Hovering a video no longer misses its opening frames or flashes a play glyph over a starting clip: the player prerolls paused, its first frame is uploaded and painted while it is still paused, and playback starts on the next frame instead of racing the GPU upload and vsync.
- A tile video that is paused, scrolled away or opened in Solo keeps its last frame instead of dropping back to the frame-0 thumbnail: paused players, frames and GPU surfaces survive Solo transitions and offscreen eviction up to the LRU cap, and their resume timestamps are cleared when the folder changes so a path-keyed position cannot outlive its file.
- Hot-upgrading a Solo video to full resolution now continues from the exact preview position, including within its first quarter second: the upgrade path only synced position past `VIDEO_RESUME_MIN_SECONDS` (0.25 s), so an upgrade made early in playback jumped back to the opening frames.
- The pending-load spinner in Solo is centred on the loading text's axis instead of ~13 pt to its right; the corner placement is kept for tile overlays.
- The title-bar pop-up menu is sized to its widest label instead of a fixed 236 px, which had let `Cut Current File` and `Open Current File in Default App` run past the box's edge. The pop-up and the pointer menu now walk one action table.
- The fullscreen breadcrumb chevron menu now takes its width from the parent it was opened on. Every crumb shared one popup id, and egui sizes a popup's area once per id and then keeps that width while the popup stays open, so a subfolder list opened straight from another crumb kept the earlier parent's width. Each crumb's child-folder popup has its own persistent id now and sets its own width from the longest label in that parent's list (or its `No subfolders` row). The fixed 240 px floor is gone, and every row is clickable across the whole box — the empty space right of a short crumb jumps there just like the text does.

## [0.5.1] - 2026-12-06

### Fixed

- The native caption bar no longer follows the OS theme instead of the app's. Windows draws that frame from _hints_ — `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)`, `SetWindowTheme`, and `DWMWA_USE_IMMERSIVE_DARK_MODE` — and every one of them is re-derived from the system setting, so none of them could outrank Windows while the app theme differed from it (and `winit` remembers no per-window preference, so it re-themes windows to the OS theme on `WM_SETTINGCHANGE` and tells egui nothing). Windows 11 build 22000 adds `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR` and `DWMWA_BORDER_COLOR`, which are explicit colours and are not re-derived; the app now writes them from its own window and text tones, the same approach VS Code, Terminal and Explorer's dark mode use. `SetWindowTheme` for the light theme now passes `NULL` rather than `""` — per Microsoft's docs an empty string _strips_ visual styles rather than restoring the default — and `WM_NCACTIVATE` forces the caption bar to repaint immediately instead of waiting for a resize or a focus change. egui's own automatic window-theme sync is off, since it drove one of those hints per pass and kept overriding the app.
- The light theme now reaches a detached window's native caption bar. Settings, Stash and the confirmation dialogs only ever set the compositor's dark-mode attribute, so the caption buttons, window menu and scrollbar kept whatever theme `winit` picked when the window was created — the _system_ theme — and the caption bar flipped between black and white whenever the app theme and the OS theme disagreed. Both theme switches are now applied together, the non-client area is told to repaint its activation state so the change is visible immediately instead of at the next focus change, and the sync is re-sent on every frame the window draws instead of being latched on the last `(hwnd, dark_mode)` pair it applied, which is what let a reused window keep a stale bar.
- Gallery, Masonry and Long Strip in the layout-mode stack are readable in the light theme. The three buttons were painted from a fixed near-black fill with white text; they now take the chrome palette, so light mode gets a light fill, dark text and a hairline border, and dark mode keeps the exact colours it had.
- Fullscreen Masonry, Gallery, and Long Strip tiles no longer get stuck permanently unloaded until hovered (including after jumping to the end of a folder, opening Solo Fullscreen, and returning). `prefetch()` now iterates `screen.visible` directly first so non-contiguous Masonry columns outside the anchor window are never skipped, `enqueue_load()` inserts into `loading_indices` before submitting to the scheduler (removing the duplicate post-submit insert in `retry_visible` and adding a panic-safe RAII cleanup guard in `coordinator_loop`) so fast worker completions can never strand an index in `loading_indices` forever, `request_visible_retry()` promotes already-queued off-screen work to urgent priority, `coordinator_loop` dispatches tasks one slot at a time instead of blocking on full-pool waves, `manga-dimension-worker` runs on its own thread without hijacking `decode_pool` or poisoning `VIDEO_PROBE_GATE` cooldowns, Home/End jumps drop stale off-screen dimension probes immediately, `manga_screen_priority_signature` hashes all visible indices, `same_visible_set` no longer suppresses demand checks while placeholders are missing, live hover playback seeds/requests the missing static thumbnail cache so unhovering never drops back to a grey placeholder, and exhausted heal-budget windows schedule a wake-up so visible blank tiles are never abandoned.
- Masonry layout geometry no longer shifts or moves tiles around after warmup completes. Off-screen video dimension probes now defer instead of caching fake `1920x1080` fallback dimensions while urgent visible decodes are active or probe slots are saturated, completing Masonry metadata warmup activates the authoritative dimension lock so late thumbnail/video decodes cannot invalidate the warmed layout, and `MangaTextureCache` tracks native full-resolution uploads so locked fallback slots never loop quality upgrades on natively small media.
- Visible tiles in Masonry, Gallery, and Long Strip no longer get stuck in low resolution after `End`/`Home` jumps, scrollbar drags, or pans: `manga_settle_upgrade_wake()` now includes `manga_settle_debounce_remaining()` (as well as scrollbar/autoscroll motion windows) so the idle loop reliably wakes when settle debounce expires to trigger Stage 2 full-quality upgrades.
- Loading spinners now stay continuously visible from grey placeholder through low-resolution previews until full-quality thumbnails finish loading (then disappear immediately once full quality or native resolution lands). Grey placeholders and low-resolution tiles awaiting quality upgrades share a continuous `manga_texture_missing_since` timer that wakes at the 300 ms threshold without triggering false placeholder-miss heals, clamps spinner placement to the visible clipped tile rect, respects `show_loading_spinners` everywhere, and also covers Solo Fullscreen and Floating Solo retained-placeholder loads.
- Video tiles using codecs without a GStreamer software decoder (such as HEVC/H.265 `.mp4` files on Windows) no longer get stuck on grey placeholders forever until hovered or starve neighboring video tiles in the probe gate. `extract_first_frame_attempt()` now aborts immediately on bus `Error` or `AsyncDone`/`Eos` without a prerolled video frame (instead of sleeping 2.5 s holding a `VIDEO_PROBE_GATE` permit on a dead pipeline) and falls back to the pre-seek preroll frame if seeking to zero fails; `extract_video_first_frame_thumbnail()` falls back to the OS shell thumbnailer first (avoiding short-lived D3D12 decoder device leaks across folder sweeps) and hardware-decoded GStreamer as a last resort; and capped video thumbnails returned below `requested_side` are recorded as full-resolution so Stage 2 quality upgrades and spinners settle cleanly.
- Video thumbnails in Masonry and live video playback in Solo Fullscreen / hover preview no longer render with distorted aspect ratios. Dimension probing (`probe_video_dimensions_with_gstreamer`, Windows shell metadata), first-frame thumbnail extraction (`extract_first_frame_attempt`), and `VideoPlayer` (`process_video_sample`, `VideoFrame::display_dimensions`) now apply non-square pixel aspect ratios (`pixel-aspect-ratio` / `System.Video.HorizontalAspectRatio` & `VerticalAspectRatio`) and container rotation (`System.Video.Orientation`) so anamorphic videos (such as `1080x1080` with `9:16` PAR) display at their true square-pixel aspect ratio (`1080x1920`). In addition, `MangaLoader` now streams dimension chunks incrementally during warmup, never writes fake `1920x1080` fallback dimensions from deferred/empty video decodes into `dimension_cache`, tracks synthetic fallback entries so `activate_masonry_authoritative_dimension_lock()` and folder metadata snapshots never lock or persist fallback dimensions, and `draw_manga_item()` fits textures whose aspect ratio diverges significantly from a transient slot rect instead of stretching them.
- Corrupted/unplayable video files no longer spin forever in Masonry, Gallery, or Long Strip, and no longer show a misleading "GStreamer library is not installed" message in Solo Fullscreen / Floating Solo. `request_visible_retry()` and stall-heal `RetryRepair::ResetState` now preserve per-index failure attempt counts across retries instead of resetting them to 0, permanently settled failed videos (`is_retry_settled`) are marked unloadable so they stop spinning, skip hover-player respawn loops, and paint the `X` failed placeholder (while gate-deferred healthy videos remain unaffected), and Solo Fullscreen / Floating Solo now renders the centered `X` error icon with the real verbose, selectable, copy-pasteable decode/playback error message (plus a Copy button) directly below it in both Light and Dark themes, reserving the missing-GStreamer notice strictly for when GStreamer is genuinely unavailable.
- Right-clicking on the Solo Fullscreen / Floating Solo error view (background, `X` icon, or the error card itself) now triggers the same center-zone back/fullscreen toggle, outer 1/9 side-zone Previous/Next navigation, and Ctrl+Right-click file action menu as normal Solo mode, while keeping left-click text selection, drag-select, Copy button, wheel scrolling, and Ctrl+C text copy guarded inside the error card.

### Changed

- All third-party material now lives under `LICENSES/`: the attribution manifest moved from `THIRD-PARTY.md` to `LICENSES/THIRD-PARTY.md` (alongside the SPDX texts, dependency NOTICE files in `notices/`, and the bundled GStreamer runtime's LGPL text in `extra/`), and the installer ships that one folder instead of four separate paths. Nothing changes in the app; the "third-party notices" shortcut now opens `LICENSES\THIRD-PARTY.md`.
- Significantly reduced cold and warm startup latency when opening images in Floating mode (~52% faster cold, ~40% faster warm): Windows `wgpu` initialization now defaults to `Backends::DX12` (instead of enumerating both Vulkan ICDs/layers and DX12 on every launch, while keeping `WGPU_BACKEND` override support), custom WGSL pipelines (`scaling`, `nv12_video`, `d3d_video`) are initialized lazily on first use instead of blocking Frame 1, GStreamer DLL probing for decoder preferences is deferred until immediately before the first `gst::init()`, and `ImageViewer::with_config` reuses the already-loaded startup `Config` instead of reading `config.ini` twice.

## [0.5.0] - 2026-12-06

### Highlights

- The renderer is `wgpu` on DX12 now, with GPU-side image scaling and a zero-copy video path: shared D3D12/D3D11 textures are imported straight into the frame instead of being copied through the CPU.
- Light theme, automatic update checks, and a gallery texture cache that keeps tiles resident until a real VRAM budget runs out.

### Added

- **Check for updates** (**Updates** card in Settings → General, default **on**): checks the newest GitHub release's `version.txt` on startup and every six hours. A found update adds a chip to the left of the title-bar buttons; clicking it opens a dialog that either downloads and installs the matching installer (AVX2 or legacy, with or without the bundled GStreamer runtime) or opens the release page. Nothing is downloaded until the chip is clicked.
- `masonry_items_per_row_max` (**Masonry** card in Settings → Files, 2–100, default **10**): the upper limit for the existing **Items per row** slider. It applies live: raising it lets the slider (and the in-view **Cols** slider) reach more columns, and lowering it pulls the current column count down to the new cap.
- `texture_cache_vram_limit_mb` (**Texture cache** card in Settings → Performance, 64–8192, default **1024**): the memory budget for textures the gallery and long-strip cache keeps resident. It applies live; lowering it releases off-screen tiles immediately, raising it releases nothing.
- `--probe-gpu` and `--probe-gpu-play` headless GPU probes. They hold a DX12 wgpu device open without a window: the first runs the per-tile load steps (shell dimensions, GStreamer dimension probe, thumbnail, mipmapped texture) and names the step after which the device was lost; the second plays a file through the real zero-copy path and reports frames delivered, frames imported and VRAM. Both write to the diag log like `--probe-video`.
- `theme` (**Theme** card in Settings → Appearance, default **system**): `system`, `light`, or `dark`, applied live to the viewer chrome, popups, Settings, Stash and the native title bars. Light mode gets its own chrome palette instead of a tinted dark one.
- Vertical tiling for tall pages: an image taller than the GPU texture limit (or taller than 4096 px and at least twice its own width) now decodes once and is sliced into 2048 px strips on a worker thread, so an 800×20000 webtoon keeps its full width instead of being shrunk to fit the texture limit.

### Fixed

- Borderless fullscreen fills the display edge to edge. The undecorated drop shadow eframe requests left the top row of every borderless window as non-client area — a dead strip that no click could reach and that left fullscreen one row short — while Windows 11 drew its own 1 px border and rounded corners over the picture. The viewer now answers `WM_NCCALCSIZE` itself and turns both DWM frame effects off, so the close button in the display's top-right corner is clickable and the picture reaches every edge.
- Opening or hovering a 4096×6216 clip no longer takes the GPU device down. `d3d12h264dec` accepts that level-6 stream and then delivers nothing — and the attempt itself faults the NVIDIA driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR`, with 200 MiB of an 11 GiB budget in use), which removes the device for the whole adapter and closed the viewer. A load whose source is larger than 4096 px a side now skips the hardware decoders up front and decodes in software; 4096×2160 and smaller keep their hardware decoder. Measured: the clip plays at 2698×4096 (~26 fps) with VRAM flat at 171 MiB, where before the driver faulted 1.1 s in.
- The viewer now draws through DX12 on Windows instead of Vulkan. Both backends were enabled and wgpu walks them in bit order, so Vulkan was picked first — while the zero-copy video interop and the DXGI device-loss diagnostics in this codebase are DX12 code, and GStreamer decodes through D3D12 anyway. The adapter, backend and DX12 flag are logged as `[gpu]` at startup.
- A video that no installed decoder can play no longer spins the load forever. The demotion retry only counted a demotion as progress, and two software decoders re-rank each other (demoting `openh264dec` forces `avdec_h264` ahead of it, demoting `avdec_h264` forces `openh264dec` back), so `openh264dec → avdec_h264 → openh264dec` rebuilt a 25 MP pipeline in a tight loop instead of failing. A retry now has to retire a decoder the load has not already tried, and the loop is capped at eight attempts; the load ends on the X card instead.
- A 4096×6216 clip plays again. The zero-copy path asked `d3d12upload`/`d3d12convert` for a native-resolution surface, and those deliver no sample at all for that stream, so the preview stayed empty and the retry chain spent its budget on it. Solo, long-strip and stash previews now bound native resolution at 4096 px a side: 4096×2160 and smaller keep zero-copy at native resolution, and a taller source is scaled to 4096 for the GPU (measured: 2698×4096 at ~26 fps).
- A video tile no longer copies the whole decoded frame to make its thumbnail. The first-frame appsink downscales against the mapped buffer instead of copying it first, so a 4096×6216 tile (97 MiB per frame) costs the thumbnail size rather than the source size while a folder's videos queue up.
- A video whose ISO-BMFF boxes nest past 64 levels is refused before a decoder sees it. `qtdemux` walks nested boxes recursively on its own thread, and a depth of a few thousand overflows that stack — `STATUS_STACK_OVERFLOW` kills the process with no panic report and no bus error. The guard is a bounded, iterative walk that reads 8 bytes of anything that is not an MP4/MOV and passes it through untouched.
- Masonry hover autoplay is back, without the crash it used to cause. Every hovered video tile started a full-size decode pipeline, so sweeping a video-heavy folder piled up 8192×8192 output surfaces and exhausted GPU memory (the device was lost, and egui-wgpu then panicked on a staging-buffer allocation that `panic = "abort"` turned into a silent process kill). Hover previews now decode at the tile's on-screen size, and a tile only starts playback after a safety check clears it: a lost device, a tile whose player already failed, or a texture cache over its VRAM budget shows an X on the tile instead of playing. A failed tile now shows the X alone. Long strip and solo playback keep their behavior apart from the decoder retry below, and a hovered player's position is still remembered for a later open.
- A decoder that accepts a stream and then delivers no frames no longer leaves a silent, dead preview. The player demotes every decoder that pipeline used and retries instead of handing a pipeline that never fills the appsink to the UI: hardware tiers walk D3D12 → D3D11 → software, and a software decoder that stays silent is swapped for the codec's next installed software decoder. A level-6 4096×6216 H.264 clip — rejected by the D3D12 decoder and undecodable by openh264dec — now plays through avdec_h264, and if no decoder can deliver a frame the load fails and the tile gets the X card. The ranks a load changes are restored once its pipeline exists, and a file that was found silent is remembered for ten minutes, so one such clip does not push every other H.264 video onto software decoding and does not pay the timeouts again when it is re-opened. There is no source-size limit.
- Scrolling away from a thumbnail and back no longer re-decodes it. Eviction used to run from a keep window around the viewport (roughly a hundred tiles per side) regardless of memory, and it also erased the loader's level bookkeeping, so a returning tile looked never-loaded and went through the full decoder again. The cache now evicts nothing while it fits the budget, and only then drops least-recently-used off-screen entries.
- Home/End jumps no longer cancel pending decodes either. They used to call `cancel_all` and bump the generation like a scrollbar drag; now only leaving manga mode entirely (exit, returning from a strip, a list change) cancels work, and the destination is still prioritized as urgent.
- Dragging the scrollbar across a folder no longer throws away the decodes it passed. A large visible-index jump used to cancel all pending work and bump the loader generation, so tiles behind the jump had to be decoded again on the way back; the destination page is still prioritized as an urgent request, and the skipped region now keeps decoding into the texture cache.

### Changed

- Manga placeholders (masonry, gallery and long strip) no longer draw an hourglass behind the loading spinner. The spinner is the only loading cue: a tile waiting on its texture shows the plain placeholder card until the spinner is due.
- Masonry, gallery and long-strip thumbnails now decode in screen order, and only as far as the screen reaches. The decode queue is no longer a 256-slot FIFO: it is a shared priority queue (`src/work_queue.rs`) that the UI re-keys on every frame whose visible set changes, so an on-screen tile jumps every speculative request still waiting, a tile the viewport left behind is demoted below it, and pending work more than two viewports away is dropped instead of decoded — it is re-requested the moment it is back on screen. The coordinator pops one pool-width wave at a time and decodes an on-screen head on its own thread, so a newly visible tile starts even while every worker is still busy with the previous wave. Folder-card thumbnails follow the same policy: the draw path re-keys each card it paints by screen position, and a card that has been off screen for 1.5 s hands its pending decode back to the budget instead of holding it while the visible cards wait.
- The D3D shared-texture cache evicts by bytes as well as by count (192 MiB per surface), because a cached handle pins the decoder-pool buffer it was opened from: sixteen handles are nothing for a 1080p stream and 580 MiB for a 4K one.
- A lost wgpu device's log line now carries DXGI's own removal reason (TDR, driver fault, or a refused allocation) and the local/non-local VRAM budget at that instant, instead of only wgpu's "Device is lost".
- Video dimension probes and first-frame thumbnails now force software decoders (`uridecodebin::force-sw-decoders`). Playback keeps the ranked hardware decoders; the per-tile pipelines are short-lived and no longer leave a hardware decoder device and its shared textures behind per file.
- A lost wgpu device is reported instead of silently killing the process: the device-lost callback and out-of-memory uncaptured errors write `device-loss.log` next to `panic.log`, and the frame loop closes the viewer before the next frame uploads through the dead device.
- The texture cache keeps its resident-byte total incrementally instead of summing every cached entry on each upload, so a large budget no longer adds per-upload CPU work that grows with the number of resident tiles.
- `texture_cache_vram_limit_mb` is the only retention limit for the texture cache: the old 16,384-entry bookkeeping ceiling is gone, since at thumbnail sizes it released tiles while hundreds of megabytes of the configured budget were still free.
- The 8-1024 slider range of `max_decode_megapixels` and the 8-256 range of `large_decode_threshold_megapixels` now bound the slider only: typing a number into the box beside it, or writing the key in `config.ini`, accepts any larger value (a typed `10000` MP really is a 10000 MP limit). Both tooltips say so, and their internal clamps now follow the setting instead of capping it.
- The renderer is **wgpu 30.0** (`eframe`/`egui` 0.37) instead of Glow; the DX12-over-Vulkan adapter choice and the panels that replaced `update()` with `logic()`/`ui()` come from that upgrade.
- Image scaling moved to the GPU (`src/wgpu_shaders/scaling.rs`): a `PaintCallback` WGSL shader does the sub-UV crop, rotation, flip and Catmull-Rom/Lanczos/nearest filtering the CPU resampler and the texture sampler did before.
- Video frames reach the screen without a CPU copy (`src/wgpu_shaders/d3d_video.rs`): GStreamer's D3D12/D3D11 output is imported into `wgpu` as a shared texture, with an NV12 YUV→RGB shader path (`nv12_video.rs`) for frames that cannot be shared.
- `large_decode_threshold_megapixels` default 64 → **16**, and `parallel_large_decodes` now tops out at **2** instead of 8. The threshold is where a full RGBA frame stops being cheap; past two concurrent decodes the limit that binds is memory bandwidth, not the slot count.
- The CUDA video path and the `enable_cuda` setting are gone. CUDA was never a GStreamer decoder tier on Windows — the setting only steered rank order — so the tier chain is D3D12 → D3D11 → software. A `config.ini` that still carries `enable_cuda` / `cuda` / `cuda_acceleration` loads normally and the key is ignored.
- Masonry thumbnails decode at the side the current scroll state calls for and only sharpen once motion has settled for `MANGA_SETTLE_DEBOUNCE_MS` (600 ms), so a sweep fills with cheap tiles first.
- The decode queue is a dedicated pool of 1-6 below-normal-priority threads instead of the shared global rayon pool, and large buffers are freed on a background thread: decode work can no longer starve thumbnails, and the UI thread never stalls inside a synchronous `VirtualFree`.

### Removed

- The fixed 4 GiB per-decode allocation ceiling. The allocation budget follows the configured megapixel limit, which is the check that decides whether a file may decode at all.

## [0.4.8] - 2026-11-25

### Highlights

- Stills up to 256 MP open instead of showing "Image is too large to decode", and a new **Decode Limits** card in Settings → Performance bounds oversized decodes by concurrency and available RAM.

### Added

- `max_decode_megapixels` (Decode Limits, 8–1024, default **256**): the largest still image the decoder opens, in decimal megapixels; replaces the fixed 64 MP ceiling and applies live.
- `large_decode_threshold_megapixels` (8–256, default **64**): what counts as a large image, i.e. where the concurrency limit and the RAM check start to apply.
- `parallel_large_decodes` (1–8, default **1**): how many images above that threshold may decode at once; the wait yields to rayon and is bounded, so it can slow a sweep but never fail a load.
- `decode_memory_guard` (default **on**): one `GlobalMemoryStatusEx` before an oversized decode refuses a file that needs more than half of the available physical memory.

### Changed

- `README.md` rewritten in the house style the other Rust Windows Series repositories use: centered icon, title, tagline, badges, and a navigation line, followed by overview, features, formats, install, usage, shortcuts, configuration, diagnostics, troubleshooting, build, architecture, and license sections.
- The repository now carries the shared series artwork under `assets/series/`, and the README closes with the Rust Windows Series table linking Background Muter, Image Viewer, Hover Preview, and Win Cleaner.

### Fixed

- 144–200 MP JPEGs, and any PNG/WebP/TIFF above 64 MP, now open and display instead of falling back to the decode-error placeholder.

## [0.4.7] - 2026-11-25

### Highlights

- Floating-mode scroll zoom no longer flickers: a native layered overlay resizes and repaints above the viewer while the real window stays cloaked, so zooming never flashes, tears, or shows the desktop.
- Zoom speed matches fullscreen exactly, and every click, drag, right-click, middle-click and shortcut made during a zoom is delivered afterwards exactly once.

### Added

- Zero-flicker floating zoom stage: a reusable layered window with a capacity-reused bitmap surface, a multithreaded fixed-point bilinear resampler, and refresh-paced atomic commits.
- Center-anchored two-stage zoom: the window grows from fit to monitor fit, then zooms and pans around the cursor, with a smooth return to centered when zooming back out.
- Lossless input handoff after a zoom: single and split double-clicks, right-clicks, middle-click autoscroll, side buttons, and held-button drag all continue where the user left off.

### Changed

- `double_click_grace_period` default raised from `0.35` to `0.50`, paired with a Windows-sized 12 px click radius.
- Floating autosize keeps the image aspect ratio down to a 48 pt minimum side and stands down after a settled zoom, so it never adds black bars or fights the zoom.
- Floating window dragging ignores the first 4 px of movement, so click tremor no longer nudges the window.
- While a zoom is in flight the viewer skips its own image layout (open Settings and Stash windows keep drawing) and the repaint scheduler idles through a short settle grace instead of spinning.

### Fixed

- Floating zoom flicker, tearing, and desktop flashes, including a one-frame hole when zooming out.
- Dropped and duplicated input after zooming, including double-clicks with a stationary cursor and right-clicks split across the zoom and the real window.
- Scroll-spam stalls from per-frame bitmap reallocation and unpaced layered-window updates.
- Autosize snapping the window back over a zoom that had just settled, and leftover smooth-scroll momentum still zooming the old path.

## [0.4.6] - 2026-11-23

### Highlights

- Every Windows surface (title bar, Alt+Tab, taskbar, thumbnails, installer and uninstaller) now uses the new per-size `RIV` app icon instead of one rescaled bitmap.
- `Open in Default App` and `Open With...` added to the file and Stash context menus, backed by the shell's own association picker.
- Video startup no longer races its own window placement: the window is DWM-cloaked until a frame at the target size has swapped, and it can no longer start completely off-screen.

### Added

- `Open in Default App` and `Open With...` menu entries in the viewer file menu (pointer and title-bar variants) and the Stash context menu.
- Shell `SHOpenWithDialog` picker, made modal to the viewer; requested while fullscreen, it exits fullscreen first and opens once the window is back.
- `windows_env::set_window_cloaked` / `is_window_cloaked` (`DWMWA_CLOAK`) and `StartupRevealState`, which uncloaks the video startup window only after a target-sized frame swaps (2 pt tolerance), 3 mismatched frames, or a 150 ms deadline.

### Changed

- `assets/icon.ico` rebuilt from the `RIV` artwork as frames drawn at 16, 20, 24, 32, 40, 48, 64, 72, 96, 128 and 256; icons are installed on `WM_SETICON`/window class and re-installed on display scale changes.
- `APP_USER_MODEL_ID` (`dev.rust-image-viewer.app`) claimed at startup so taskbar buttons group under the identity the installer stamps on its shortcuts.
- The NSIS uninstaller uses the installer icon instead of MUI's stock one.
- Stash menu is built from entries (actions and separators) rather than a flat action list.

### Fixed

- Video startup pinned the window off-screen at `(-10000, -10000)` before its first frame; it now stays on-screen, is cloaked through the first frame's `set_visible(true)` and initial resize, and places itself with a synchronous `SetWindowPos`, clearing stale queued placements so `WM_PLACE_RECT` cannot overwrite it. The window is uncloaked at the top of the frame after the reveal frame has swapped.
- Cover, resize ghost, layout clamping, autohide and ghost stepping all skip a startup window that is not yet shown or still cloaked, and the repaint scheduler never parks while it is cloaked.
- `window_geometry::clamp_into` left a window completely off the left edge of a display; it is now pulled back onto the work area.
- GitHub issue forms validate again (`placeholder` moved under `attributes`, `Layout:` options quoted), so the bug template is listed in the new-issue chooser.

## [0.4.5] - 2026-11-17

### Highlights

- Tear-free fullscreen and layout transitions using a native snapshot cover overlay during window resizing and mode changes.
- Enhanced Stash window with clipboard shortcuts (`Ctrl+C`, `Ctrl+X`), `Delete` key support, badges, selected file counts, and improved virtualization responsiveness.
- Multi-monitor window stability persisting side windows (Stash, Settings) in physical pixels to prevent DPI scale drift.

### Added

- Native snapshot cover overlay suppressing background tearing and desktop flashes during fullscreen toggles and mode switches.
- Stash clipboard operations (`Ctrl+C` copy, `Ctrl+X` cut) with visual badge feedback and `Delete` key support.
- Selected file counter and active cursor position indicators in the Stash window caption.
- GitHub issue templates for bug reports, feature requests, and performance tracking.

### Changed

- Stash and Settings windows persist position and dimensions in physical pixels across multi-monitor setups.
- Breadcrumb bar supports direct path editing for folders and files with Lucide icon styling.

### Fixed

- Prevented Stash gallery scrollbar from terminating before reaching the end of large file collections.
- Corrected fullscreen and snap window placement across multi-display DPI transitions.

## [0.4.4] - 2026-11-14

### Highlights

- Dedicated Stash native window to manage, filter, preview, and organize marked files across folders with drag-and-drop and persistent storage.
- Multi-step Undo/Redo (`Ctrl+Z`, `Ctrl+Y`) for destructive file operations (recycle bin deletions, renames, stash removals) backed by detached confirmation dialogs.
- Multi-window lifecycle preserves open Settings and Stash windows when the viewer is closed, parking the viewer off-screen for seamless reopening.
- Floating mode remembers window position and size ceiling across files (`floating_mode_remember_position`).
- Viewport and camera memory keeps fullscreen zoom/pan across reopens and preserves Long Strip and Masonry scroll positions during solo view excursions.
- Major codebase refactoring: decomposed the monolithic `main.rs` into structured `src/app/` submodules and modularized loader, player, cache, and settings crates.

### Added

- Detached native Stash window with rubber-band multi-selection, keyboard navigation, hover preview cards, details inspector, and context menu actions.
- File action Undo and Redo stacks (`Ctrl+Z` / `Ctrl+Y`) with detached confirmation dialogs verifying Recycle Bin restorable status.
- Detached, vertically resizable dialog windows for delete and rename confirmations with native close button support.
- `floating_mode_remember_position` option to maintain floating window placement and size ceiling across folder navigation.
- Right-click "Reset to Default" per-row context menu in the Settings dialog.
- Drag-and-drop file support directly into the Stash window.

### Changed

- Closing the viewer leaves active Settings and Stash windows open; reopening restores the viewer to its prior position, size, or fullscreen state.
- Excursions to solo view from Long Strip or Masonry preserve layout cameras and scroll offsets without contaminating solo view state.
- Decoupled crate root into modular packages: `src/app/`, `src/manga_loader/`, `src/video_player/`, `src/settings_registry/`, `src/metadata_cache/`, `src/image_loader/`, and `src/config/`.
- Extracted standalone documentation for shortcuts, configuration, diagnostics, and troubleshooting.

### Fixed

- Reopening a viewer closed in fullscreen restores directly back into fullscreen mode with its previous camera.
- Pinned stash tile sizes and gaps so window resizing maintains grid stability without sliding or snapping.
- Centered hint text vertically in single-line text fields and fixed padding hit-testing to prevent spurious line-start selection.
- Native title-bar close buttons in confirmation dialogs now correctly cancel the dialog instead of being ignored.
- Details column preview images in Stash are decoded at the column paint size and capped at window height.

### Maintenance

- Replaced monolithic modules with domain-scoped directory packages and modular wiring.
- Added test coverage for undo/redo history stacks, recycle bin restoration tracking, and stash geometry.

## [0.4.3] - 2026-11-11

### Highlights

- Video thumbnail retry scheduler now uses a revive-window model: thumbnails that fail or time out park the pump and schedule a timed re-open instead of burning retry budget on gated probes.
- Corrupt GIFs no longer pin the CPU in strip/masonry; they are marked unloadable immediately.

### Fixed

- Revive window open/closed state guards scheduling, wake-up registration, and hit-test entry.
- Pump interval is shared and parked wake-up is capped at 250 ms (shortest revive window is 1 s).
- A refused retry window no longer counts as issuable demand; decode failures are not double-charged.
- Dead thumbnails are bounded in decode cost; a video stays off the X card when only its thumbnail fails.
- First frame of video tiles is decoded through the alpha-aware extractor.

### Maintenance

- Internal rename: hover guard named for what it reports; `is_none_or` used for ceiling check.

## [0.4.2] - 2026-11-10

### Highlights

- The release now carries two builds of the same version: default AVX2 (`-C target-cpu=x86-64-v3`) and a `-legacy` SSE4.2 build (`-C target-cpu=x86-64-v2`), with standalone and bundled-GStreamer installers plus bundled third-party notices.
- A tabbed, searchable Settings dialog now runs in its own dedicated window with live preset management (`default.ini` and user presets), reset to defaults, and auto-loading on selection.
- Multi-monitor geometry tracking ensures floating window drags hold the cursor across DPI changes, maximization respects the active display's work area, and windows stay reachable across displays left of primary.
- A unified `Demand` loader interface replaces hand-sequenced loading calls, adds stuck-tile self-healing, and gates video thumbnail probing to prevent worker thread exhaustion.

### Added

- Dedicated Settings window with categorized tabs, preset loading/saving/deleting, inline search, and a centralized configuration registry (`src/settings_registry.rs`).
- Crisp Lucide SVG icons across menus, video transport, and settings dialogs.
- Physical display geometry module (`src/window_geometry.rs`), 10% default scroll-wheel zoom notch, and environment-gated crash/freeze diagnostics (`env.local`).
- Opaque fallback for VP8/VP9 alpha WebM files whose alpha decodebin fails (`video_alpha_opaque_fallback`, default on, live-apply), and `--probe-video` printing the alpha decodebin ranks, the autoplugged alpha path and the recorded fallback reason (`src/probe_video.rs`).

### Changed

- Replaced 41 hand-sequenced manga loading calls with a unified `Demand`/`DemandPlan` interface in `src/manga_loader.rs`.
- Centralized viewer mode transitions in `src/viewer_mode.rs`, texture upload/mipmap pipeline in `src/texture_upload.rs`, and cache-key identity in `src/cache_key.rs`.
- Window title bar now collapses the file name before file metadata on narrow windows, and opening Settings while active refocuses the existing window.
- Video transport arrows, play/pause and the mute speaker are drawn as vector glyphs from one round control family, the mute state taking the Lucide `volume-2`/`volume-x` artwork, instead of font glyphs and an emoji.
- Video control commands are coalesced, decoder demotion is recoverable, and diagnostics name the blocking segment rather than only the stage.

### Fixed

- Stuck or corrupted manga tiles self-heal to prevent preload pipeline stalls, and the preload queue pumps on outstanding demand rather than in-flight backlog.
- Video thumbnail extraction and folder placeholders now run behind a concurrency gate (`VIDEO_PROBE_GATE`) to prevent UI and background worker starvation.
- Video playback offloads blocking GStreamer control calls (e.g. EOS restart) to a dedicated thread, and oversized textures/allocations are rejected before decoding.
- Full chrome bar moves floating windows during drag, cursor anchors latch reliably, and multi-monitor scale transitions preserve zoom scale and window bounds.
- A wedged video decoder is demoted to the codec's installed software fallback instead of gating tile playback for the rest of the session, and video probes cool down per index after a gate timeout.
- VP8/VP9 alpha WebM files that made `alphacombine` error before prerolling played no sample and showed an empty first-frame thumbnail or a dead play button; they are retried with the alpha decodebin ranked NONE.
- The previous/next arrows no longer render as blobs, and the mute toggle no longer renders at the font's size and weight.
- Changelog release headings carry the bare version (`## [0.4.2]`) while tags keep the `v`, and every workflow extracts and guards a section by version, so a `v0.4.2` tag matches `## [0.4.2]`.

### Maintenance

- Shipped complete third-party attribution and LGPL notices for installers and GStreamer runtime bundles (`THIRD-PARTY.md`, `NOTICES/`).
- Build pipeline improvements with thin LTO for fast dev rebuilds, fat LTO for release builds, and minimum supported Rust version set to 1.99.

## [0.4.1-rc.5] - 2026-08-12

### Highlights

- Closing the app now follows a fast-exit flow: pending loads/probes are cancelled, runtime caches are discarded, and the metadata-cache writer is shut down cleanly before the window closes.
- All blocking GStreamer calls (state changes, seeks, element queries) are bounded by hard timeouts, so a wedged hardware decoder can never freeze the UI thread or the media-load worker.
- Playback loads that time out automatically retry with the next hardware-decoder tier demoted (D3D12 → D3D11 → CUDA → software) for the rest of the session.
- Unstable AV1 hardware decoders are demoted proactively (startup rank override, live re-application after every `gst::init`, and stall detection during playback), keeping navigation snappy on affected NVIDIA driver configurations.

### Changed

- Exit requests (window close, confirmed exit, shortcut) now route through `begin_fast_app_exit`, which cancels pending media-load/probe work, drops runtime caches, and triggers metadata-cache shutdown instead of just toggling the exit flag.
- Decoder-rank preferences from `config.ini` are applied before any GStreamer initialization, and the AV1 stability demotion is re-applied on live feature objects after every `gst::init` so thumbnail-probe workers cannot bypass it.
- Hardware-decoder tier demotion is tracked process-wide (`DEMOTED_HARDWARE_TIERS`) by the load-time fallback, while the stall-detection path demotes the AV1 hardware decoders directly.
- Position and duration queries are rate-limited and served from a short TTL cache; once a pipeline is detected as wedged, per-frame queries stop spawning helper threads.

### Fixed

- A hung hardware decoder (e.g. `d3d12av1dec` on some NVIDIA driver configurations) could block `set_state`/`seek`/queries indefinitely, freezing video navigation; these calls now time out, mark the player wedged, and report a "Timed out" error.
- GStreamer thumbnail/probe pipelines (first-frame extraction, dimension probing, manga thumbnails) used unbounded blocking calls; they now use the same timeout-wrapped state changes and seeks.
- A playing pipeline that delivers no frame for ~3 s (after a 3 s start grace, excluding buffering, EOS, and in-progress seeks) is treated as a stalled hardware decoder: the AV1 hardware decoders are demoted immediately and again at drop time, so the next AV1 file loads without a state-change timeout delay.

### Maintenance

- Added unit coverage for the fast-exit preparation, metadata-cache shutdown waiting/flagging, GStreamer timeout behavior, timeout-error classification, and decoder tier/AV1 demotion list ordering.
- Reverted an experimental in-place masonry reflow for dimension-only updates; masonry layout rebuilding behavior is unchanged.

## [0.4.1-rc.4] - 2026-06-03

### Highlights

- Fullscreen view-state memory in RAM with configurable zoom/pan preservation between floating and fullscreen.
- Long Strip can reset to a fitted view when returning from solo fullscreen (`manga_long_strip_reset_fit_on_fullscreen_exit`).
- Launching without a file now opens a 500x500 window ready for drag-and-drop.
- Solo image LOD targeting now uses live zoom targets in floating mode to reduce refresh churn.
- Manga video preview controls are hidden in grid layouts (Masonry/Gallery) while remaining in Long Strip.

### Changed

- Viewport close handling is centralized with confirmation-aware close commands.
- Solo image load completion can preserve the current view when LOD refreshes finish in floating mode.
- Fullscreen exit clears cached view states when RAM view memory is disabled.

### Fixed

- Retained media placeholder rules were tightened to avoid stale or blank frames during swaps.

### Maintenance

- Added unit coverage for fullscreen view-state memory, floating fullscreen view transfers, startup window sizing, and live zoom LOD sizing.
- Removed outdated package-version notes from the changelog.

## [0.4.1-rc.3] - 2026-05-21

### Highlights

- Added configurable window-title path mode (`window_title_show_full_path = auto|true|false`) with smarter truncation for narrow title bars. Auto shows filename in floating mode and full path in fullscreen/masonry/long strip.
- Solo image loading now targets quantized texture-side LODs, prewarms neighbor textures, and refreshes higher-resolution textures when zoom or viewport size demands it.
- Masonry metadata warmup can pause and resume across mode transitions to avoid unnecessary preload churn while preserving progress.

### Changed

- Added a short-circuit exit path so close requests skip additional per-frame work.
- Masonry metadata warmup clears transient interaction latches on focus loss to keep background preloading moving.

## [0.4.1-rc.2] - 2026-05-15

### Rendering And Resize Pipeline

- Added a shared `src/image_resize.rs` module for RGBA resize and texture-limit downscaling.
- Consolidated the repeated `fast_image_resize` convolution path previously duplicated in `src/main.rs`, `src/image_loader.rs`, and `src/manga_loader.rs`.
- Preserved the fast FIR path first, with the existing `image::imageops::resize` fallback for layouts that FIR rejects.
- Kept no-op downscale allocation-free by returning borrowed pixel slices when the decoded image already fits within the active texture limit.

### Memory Safety And Regression Coverage

- Added unit coverage for invalid RGBA buffer handling so malformed pixel lengths fail without panicking.
- Added unit coverage for the no-op downscale borrow path to guard against accidental allocations in the common case.
- Centralized future GPU-offload decisions behind one resize boundary, reducing the chance that static image, animated image, manga, and video-thumbnail paths diverge.

### Threading And Upload Flow Notes

- Manga worker decoding still produces CPU RGBA buffers and the UI thread still owns texture uploads.
- The refactor keeps worker-side downscale behavior unchanged while making the CPU resize stage easier to profile, replace, or bypass when a GPU-backed scaling path is introduced.
- No public configuration, shortcut, cache schema, or media-format behavior changed in this release candidate.

## [0.4.1-rc.1] - 2026-05-14

### Highlights

- Added fullscreen Gallery layout mode alongside the existing Long Strip and Masonry reading layouts.
- Added Gallery-specific shortcut names and default bindings while preserving the existing Masonry action implementation paths.
- Improved fullscreen solo-view preloading so next/previous navigation momentum biases neighbor probing in the direction the user is moving.
- Refactored folder-navigation image-list handling so synthetic folder entries are normalized consistently and new folder entries can be merged without rebuilding unrelated state.

### Added

- `MangaLayoutMode::Gallery` as a first-class fullscreen layout option.
- `layout_is_gallery` in the Masonry/Gallery session snapshot so cached layout metadata is restored only for the matching layout family.
- Gallery shortcut aliases for pan, open item, freehand autoscroll, mark, toggle mark, directional pan, wheel scroll, and zoom actions.
- A new `GALLERY SHORTCUTS` section in `assets/config.ini` with defaults for mouse, wheel, keyboard, and modifier-driven Gallery controls.
- Solo fullscreen preload momentum tracking with a short linger window, allowing preload probes to favor the navigation direction after repeated next/previous movement.

### Changed

- Shared Masonry action parsing now accepts Gallery action names such as `gallery_pan`, `gallery_goto_file`, `gallery_scroll_down`, and `gallery_zoom_in`.
- Folder-navigation media lists now pass through one normalization path before being stored, reducing duplicated filtering around synthetic folder entries.
- Folder metadata snapshot persistence and restoration now apply to the Gallery layout where the same cached folder-dimension data is valid.

## [0.3.9] - 2026-05-14

### Highlights

- Windows video decoding now prefers D3D12 with optional CUDA and capability status readouts, plus new hardware-acceleration switches.
- Animated WebP playback (streaming frames) and GIF/WebP FPS overrides with presets, slider, manual input, and wheel-guarded adjustments.
- Fullscreen breadcrumb navigation with history, child-folder popups, and a persistent show/hide toggle.
- Marked-file workflows across modes with keyboard shortcuts, bulk cut/copy/paste/delete/rename, and optional auto-unmark after paste.
- Metadata cache simplified to dimensions/type/animation with automatic reset on old schema or corruption, plus faster WebP header detection.

### Added

- Windows folder shortcuts (`.lnk`) now resolve to their target directories during navigation scans.
- Breadcrumb child-folder menus show available Windows drive roots when browsing a drive root.
- D3D12 and CUDA decoder preference support with in-app capability status.
- Performance toggles: `show_fps_update_interval_ms`, `use_hardware_acceleration`, `enable_d3d12`, `enable_cuda`.
- Animated WebP playback with progressive frame streaming in solo view.
- GIF/WebP FPS override UI with presets, slider, and manual input.
- Breadcrumb address bar with back/forward/up navigation, history popups, and child-folder menus.
- Marking shortcuts for hovered files in floating, Long Strip, and Masonry modes.
- `videos_only_navigation` to limit next/previous to video-like media in playback mode.
- Panic crash log output to `%TEMP%\rust-image-viewer\panic.log` on Windows.
- Symlink-aware directory enumeration so linked folders/files appear in navigation lists.

### Changed

- Masonry metadata warmup now detects probe stalls and seeds fallback dimensions to keep layout progress moving.
- Hardware decoder selection now ranks D3D12 first, then D3D11, with optional CUDA ranking and a full software fallback.
- FPS overlay refresh is throttled and aligned with the primary monitor refresh rate.
- Video resume positions now use path-keyed preview caches for stable strip/masonry focus recovery.
- Seamless video transitions reuse the active frame to avoid first-frame thumbnail flashes.
- Video seek policy waits for pipeline state stabilization for smoother accurate seeks.
- Metadata cache schema now stores only dimensions, file type, and animation flag; old thumbnail tables are retired.
- WebP animation detection reads header chunks instead of full decode.
- Masonry metadata warmup defers its first tick to avoid heavy work before first paint.
- Slider visuals are smoother and scroll-wheel adjustment is guarded for volume and FPS controls.
- Breadcrumb child-folder popup tracking is centralized per active segment, and the bar visibility is persisted in config state.
- Breadcrumb toggle icons now use embedded SVG assets for crisp scaling.
- Explorer reveal no longer retries selection to avoid spawning multiple windows.
- AppData config sync at build time is now opt-in via `RIV_SYNC_APPDATA_CONFIG_AT_BUILD`.
- Release workflows were refined for tag gating and simplified Windows deploy paths.

### Fixed

- Solo video textures now track their source path to prevent stale frames from appearing on unrelated videos.
- Seek and volume drags now finalize if the pointer is released outside the control.
- Video resume seeks ignore tiny offsets and reset PTS on accurate seeks for stability.
- Stale hover preview resume state during dense masonry navigation by pruning via spatial-index visibility.
- Layout reflow/squash when video output bounds downscale frames at low zoom.
- Corrupted or legacy metadata cache files are deleted and recreated on open.

## [0.3.9-rc.7] - 2026-05-10

### Highlights

- Metadata cache records were simplified (dimensions + file type + animation flag) with automatic reset on old schema or corruption.
- Animated GIF/WebP FPS overrides now include manual input and safer slider/wheel interaction.
- Directory scans now include symlinked files and folders for navigation.

### Added

- Manual FPS input for animated image playback overrides.
- Symlink-aware directory enumeration for media lists.

### Changed

- Metadata cache file type and animation detection now read headers only, and the old thumbnail schema is retired.
- Masonry metadata warmup defers its first tick to avoid heavy work before the first paint.
- Slider UI now uses smoother visuals and a scroll-wheel guard for volume and FPS controls.
- Windows CJK font loading now revalidates the active path before queuing the font load.

### Fixed

- Corrupted or legacy metadata cache files are deleted and recreated on open.
- WebP animation detection avoids full decode by inspecting header chunks.

## [0.3.9-rc.6] - 2026-05-09

### Highlights

- Breadcrumb navigation now supports child-folder popups with steadier scrolling and clearer empty-folder handling.
- Masonry warmup overlays stay visible briefly so fast scans still show progress feedback.
- Video seek/volume interactions are more resilient when the pointer is released outside the control.

### Added

- Panic-report hook that writes a crash log to `%TEMP%\rust-image-viewer\panic.log`.

### Changed

- Breadcrumb child-folder popup tracking is now centralized per active segment for cleaner focus behavior.
- Explorer reveal no longer retries selection to avoid spawning multiple windows.

### Fixed

- Seek and volume drags now finalize if the primary pointer is released outside the control.

## [0.3.9-rc.5] - 2026-05-05

### Highlights

- Seamless video transitions now reuse the active frame across mode switches to avoid thumbnail flashes.
- Resume positions are captured more reliably when video players are recycled or playback becomes unavailable.
- Video seeks wait for pipeline state stabilization to reduce playback glitches.

### Changed

- Manga video resume positions now come from the path-keyed preview cache during focused load requests.
- Mode-switch placeholders avoid drawing first-frame thumbnails when resuming or performing seamless handoffs.
- Resume-seek injection during viewer initialization was removed to avoid unintended playback jumps.
- Removed outdated TODO note about GIF high-FPS rendering in dense layouts.

### Fixed

- Improved video seek stability by waiting for pending pipeline state transitions before issuing seeks.

## [0.3.9-rc.4] - 2026-05-05

### Highlights

- Windows video decoding now prefers D3D12 when available with an optional CUDA path, plus in-app capability status readouts.
- FPS overlay refresh is throttled and monitor-aware for steadier diagnostics.
- Video resume and preview handling are more stable across seek and mode transitions.

### Added

- Performance config switches: `show_fps_update_interval_ms`, `use_hardware_acceleration`, `enable_d3d12`, `enable_cuda`.
- Video decode capability detection for D3D12 and CUDA availability.
- D3D11 zero-copy appsink path for decoder-backed video frames when supported.

### Changed

- Decoder ranking now considers D3D12 first, then D3D11, with optional CUDA ranking; hardware decode can be fully disabled.
- FPS overlay uses the primary monitor refresh rate when smoothing display.
- Manga preview resume positions are stored by path to survive index churn during strip/masonry navigation.
- Build-time AppData config sync is now opt-in via `RIV_SYNC_APPDATA_CONFIG_AT_BUILD`.

### Fixed

- Video resume seeks now ignore tiny offsets and reset PTS on accurate seeks to avoid timing glitches.
- Manga video preview textures now clear and rebind more safely during mode switches.

### Known issues

- GIFs with very high custom FPS can render too quickly in dense strip/masonry layouts.

## [0.3.9-rc.3] - 2026-05-04

### Highlights

- Manga video previews now autoplay on focus/hover and resume from the last preview position while items stay visible.
- Manga video layout sizing now uses source dimensions to avoid low-zoom reflow and keep masonry/strip geometry synchronized with playback.
- WebP animation probes and thumbnail caching were optimized to reduce repeated work during dense browsing.

### Added

- RAM-only resume-position tracking for manga video previews, pruned via spatial-index visibility to keep hover resume stable.
- Autoplay support in manga focused-video startup, including resume-seek on load when a preview position is available.

### Changed

- Focused manga video load policy was reworked to synchronize state during LOD refresh (position, mute, volume) and drop the short-lived cooldown in favor of source-quality long-strip playback without zoom-driven restarts.
- Video dimension probing now prioritizes cached metadata and fast probes before heavier extraction, with masonry queuing dimension updates when real sizes are known.
- Video thumbnail cache key tag bumped to `v3`, and first-frame extraction wait windows were adjusted for more reliable thumbnails.
- Manga loader now prefers the persistent static-thumbnail pyramid for definitively static formats and avoids repeat video probes after failed thumbnail extraction.
- Pointer-anchored zooming in manga layouts now invalidates layout caches more selectively for smoother low-zoom navigation.
- TODO list refreshed to remove completed tasks and clarify known bugs.

### Fixed

- Cascading layout reflow/squash when video output bounds downscale frames at low zoom.
- Stale hover preview resume state during dense masonry navigation by basing pruning on spatial-index visibility.

## [0.3.9-rc.2] - 2026-05-03

### Highlights

- Corrective pre-release cut to align project version metadata and release notes after `v0.3.9-rc.1`.

### Changed

- Bumped crate/package version to `0.3.9-rc.2` for the next release-candidate cycle.
- Added this `v0.3.9-rc.2` changelog entry based on the current commit state after `v0.3.9-rc.1`.

## [0.3.9-rc.1] - 2026-05-03

### Highlights

- Release workflow polish for pre-release tags and streamlined Windows release binary generation.
- Deploy/test workflow naming and tag handling were cleaned up for clearer release operations.

### Added

- A dedicated `cargo build --release` step in deploy and manual-deploy workflows before installer packaging.

### Changed

- Refined the installer build script release-binary helper to streamline artifact generation for installer builds.
- Renamed the workflow display name from `Deploy Test` to `Test` for clearer action history.
- Updated deploy workflow tag filtering behavior by removing an exclusion pattern that blocked version-tag releases.

## [0.3.8] - 2026-05-02

### Highlights

- Stabilized floating window behavior during drag, zoom, and resize so manual sizing and centering stay predictable.
- Added animated WebP playback with per-media GIF/WebP FPS override controls, plus videos-only navigation support for video-like media.
- Improved video playback transition quality with safer output sizing, better WebM probing/thumbnail handling, and reduced stutter during audio-track changes.
- Hardened release packaging/deploy flows around NSIS/manual workflow paths and centralized OS-aware app config/data path resolution.

### Added

- Animated WebP playback path with frame streaming support, plus GIF/WebP FPS override controls (preset and slider paths).
- `videos_only_navigation` option so next/previous in video-like playback can skip non-video-like files.
- Language-aware subtitle/audio labeling support (including script fallback profiles) for more reliable track presentation.
- Deferred audio-track switching path to reduce playback disruption while changing tracks.
- `src/app_dirs.rs` helper module to centralize OS-aware app config/local-data path resolution using the `directories` crate.
- Manual tagged release workflow support (`manual-deploy.yml`) with release/tag guardrails.
- INI configuration parsing/rendering tests for config safety.
- Legacy WiX/MSI install detection in the NSIS installer, including automatic migration-path uninstall handling before NSIS install continues.

### Changed

- Floating window resize/zoom/autosize behavior to preserve pan/center intent and avoid unintended native snap/oversize regressions.
- Solo video output-bound calculations and texture-dimension handoff to keep aspect transitions stable.
- Masonry hover autoplay/preview handling for smoother focus recovery and more consistent scroll-driven behavior.
- Manga video placeholder/retry/dimension flows for WebM/video thumbnails were refined for safer stale-result handling and fallback behavior.
- Deployment pipeline flow now removes legacy nightly/WiX paths, standardizes tag-driven release creation, and aligns installer output handling.
- Config, metadata cache, and folder-travel cache path resolution now use `directories::BaseDirs` (with executable/temp fallbacks) instead of direct `APPDATA`/`LOCALAPPDATA` reads.
- Windows build metadata resources and packaging metadata were expanded for product identity/version presentation.
- NSIS finish-page behavior was simplified by removing the post-install "run app now" action wiring.

### Fixed

- Window-size jitter and unexpected resize jumps while interacting with zoom in floating mode.
- Several track-selection and subtitle-state edge cases during video playback transitions.
- Installer upgrade path now better handles legacy WiX-based installs by forcing uninstall earlier and reducing side-by-side install conflicts.

## [0.3.7] - 2026-04-28

### Highlights

- Added a fullscreen breadcrumb address bar with back/forward/up navigation and a hoverable folder-history popup for fast folder travel in manga modes.
- Added Windows cut/copy/paste for marked files, including Ctrl+V handling and optional auto-unmark after paste.

- Folder navigation history tracking with a back-history popup and truncated path labels.
- Breadcrumb segment menus for quick jumps into child folders.

### Changed

### Fixed

- Directory resolution and refresh after paste/delete operations.

## [0.3.6] - 2026-04-23

### Highlights

- Added richer folder navigation and breadcrumb interaction with improved entry display, secondary-click support, and folder travel restoration for manga and masonry workflows.
- Introduced masonry snapshot and preload resilience, including in-memory snapshot hydration, cached metadata preload, and stable dimension locking to preserve layout across mode switches.
- Expanded folder placeholder browsing with preview thumbnail caching, generation-aware load requests, preview scan handling, and reduced thumbnail load concurrency for smoother directory browsing.
- Improved video playback reliability with GPU texture reuse, stale dimension probing handling, and Windows COM/window-handle validation.
- Streamlined startup and config maintenance by deferring directory work when cached data is available and normalizing `config.ini` automatically during idle-time maintenance.

### Added

- Folder navigation entry and enhanced media directory handling for folder and breadcrumb display.
- Breadcrumb bar improvements with better display, interaction, and secondary-click support.
- Manga/masonry-mode improvements: dimension locking, snapshot management, in-memory snapshot caching, and pending restore after metadata preload.
- Folder placeholder preview thumbnail caching and improved preview media path collection.
- Masonry preload focus-loss handling and background loading logic improvements.
- Metadata cache enable/disable control and optimized cached path stamping for preview metadata access.

### Changed

- Optimized video texture handling by reusing GPU textures and improving bus message processing.
- Reduced concurrent thumbnail loads to improve stability during heavy folder browsing.
- Refined fast startup logic to defer directory work and improve cached image handling.
- Normalized `config.ini` content and template ordering automatically during idle maintenance.
- Refactored folder key retrieval and path validation, and improved stale dimension probing handling.

### Fixed

- Improved COM initialization handling and validated window handles in the Windows environment.
- Dropped stale dimension probing requests and results to prevent outdated behavior.
- Enhanced folder placeholder thumbnail request handling and preview scan state management.

## [0.3.5] - 2026-04-19

### Highlights

- Added a Windows installer with EULA, product icon, license metadata, and file associations for image and video formats.
- Upgraded the installer toolchain to WiX Toolset v7 and streamlined installer build, packaging, and workflow integration.
- Improved modifier-wheel panning by normalizing viewport movement for more consistent scrolling behavior.

### Added

- WiX installer build process with bundled GStreamer support.
- Image and video file association support in the Windows installer.
- EULA presentation, product icon, and license information in installer metadata.
- Product version normalization and resolution functions for installer packaging.

### Changed

- Upgraded Windows packaging to WiX Toolset v7 and improved workflow integration.
- Refined modifier-wheel panning logic with viewport normalization and explanatory comments.

## [0.3.4] - 2026-04-02

### Highlights

- Video handling now degrades gracefully when GStreamer is unavailable: probing and thumbnail paths keep working, and the UI shows clearer unavailability feedback.
- Windows Explorer integration was hardened with more reliable path revealing, safer quoted-path handling, and COM-backed folder selection retry behavior.
- Multi-item navigation and rendering quality were improved with smoother transition behavior, mipmap-backed static textures, and cache tuning.
- Added a shortcuts help modal and a direct "Open file location" flow to improve discoverability and troubleshooting.

### Added

- Runtime GStreamer availability detection and dedicated playback-unavailable UI state handling.
- Video thumbnail extraction and video-dimension probing paths that do not require GStreamer to be present.
- A shortcuts help modal and "Open file location" functionality.
- Windows COM integration for folder selection with retry support.

### Changed

- Removed the `gstreamer-pbutils` dependency from runtime probing paths.
- Refined fit-zoom behavior using `fit_zoom_for_target_height`.
- Updated thumbnail caching and memory-allocation limits for steadier behavior under heavy browsing.
- Enabled startup preload support for Masonry mode.

### Fixed

- Reduced black-flash artifacts during manga navigation transitions.
- Improved Explorer path-reveal robustness for quoted and edge-case paths.
- Improved video window positioning and error messaging when playback cannot start.

## [0.3.3] - 2026-03-10

### Highlights

- The mouse cursor now auto-hides after 3 seconds of pointer idle anywhere in the viewer, while staying visible over UI surfaces such as buttons, chips, zoom controls, seekbars, and menus.

### Added

- New `cursor_idle_hide_delay` setting in `config.ini` for configurable cursor auto-hide timing.

### Changed

- Idle cursor hiding now applies across the viewer background and media area, but remains disabled while the pointer is over visible UI surfaces.

## [0.3.2] - 2026-03-10

### Highlights

- Masonry freehand autoscroll now tracks real viewport motion and keeps the loader's visible index in sync, improving placeholder recovery and visible-quality refinement during held autoscroll.
- Keyboard copy and cut actions in Long Strip and Masonry now resolve targets more predictably by preferring marked files and otherwise following the hovered item.

### Changed

- Refactored hovered manga-item detection into a shared helper so multi-item input routing uses the same hit-testing path across clipboard actions and other pointer-driven logic.
- Masonry texture-target sizing and visible-quality deferral now treat active autoscroll separately from other navigation states.

### Fixed

- Copy and cut shortcuts no longer fall back to stale current-item selection while navigating dense multi-item layouts.
- Masonry autoscroll no longer leaves loader-visible index tracking lagging behind large viewport jumps.

## [0.3.1] - 2026-03-10

### Highlights

- Masonry mode now remembers scroll position across layout switches and reuses cached tile data more aggressively, smoothing transitions and reducing jitter.
- MangaLoader scrollbar state is tracked and can be synchronized with external visible‑index controllers for tighter coordination between views.
- Introduced a pending media directory scan kind to more clearly represent and manage scan states during background indexing.
- Updated `.gitignore` to exclude a new `tmp` directory used for ephemeral files.

### Added

- Pending media directory scan kind for improved scan state management.
- `.gitignore` entry for the `tmp` folder.

### Changed

- Masonry cache and scroll restoration logic enhanced for better reuse and continuity.
- MangaLoader now tracks its scrollbar and exposes an external visible index sync mechanism.

## [0.3.0] - 2026-03-09

### Highlights

- Added file marking system with visual indicators and keyboard shortcuts.
- Clipboard and file action menu enhancements, including Windows system clipboard clearing and improved deletion handling.
- New image/video flip functionality with keyboard shortcuts.
- Project renamed to `rust-image-viewer` and comprehensive documentation added (architecture, contributing, security, code of conduct).
- Deployment workflow improvements with release existence checks and nightly metadata resolution.
- Optimization of masonry cache management for smoother mode switching and performance.
- README revisions including example video links and formatting fixes.

### Added

- File marking UI, global shortcuts, and configurable border color.
- Clipboard management improvements and system clipboard clearing on Windows.
- Marking options in file action menu.
- Image/video flip commands.
- Documentation: ARCHITECTURE.md, CONTRIBUTING.md, SECURITY.md, CODE_OF_CONDUCT.md.
- Example video links in README.
- Enhanced deployment workflows.

### Changed

- Project rename to `rust-image-viewer`.
- Refactored clipboard operations and file deletion handling.
- Code structure refactor for readability and maintainability.
- Revised README content for clarity and detail.

### Fixed

- README formatting corrections.
- Updated architecture and security documentation for clarity and consistency.

## [0.2.4] - 2026-03-08

### Highlights

- Deployment workflow improvements with release existence checks and nightly metadata resolution.
- Added image/video flipping functionality with keyboard shortcuts.
- Project renamed to `rust-image-viewer` and README extensively revised.
- Masonry cache management optimized for smoother mode switching and performance.
- Example video links added to documentation.

### Added

- Image/video flip commands.
- Example video links in README.
- Deployment workflow checks and nightly metadata handling.

### Changed

- Project rename to `rust-image-viewer`.
- Masonry cache management improvements for mode switching.
- README content revised for clarity, detail, and formatting.

### Fixed

- README formatting issues.

## [0.2.3] - 2026-03-08

### Highlights

- Introduce a new solo media probing system with caching for images and videos, speeding up display size calculations and texture handling on open.
- Precise fullscreen rotation support including keyboard shortcuts, step‑degree configuration, and adjustable animation speed.
- Mouse‑repeat actions enable smoother manga navigation in long‑strip mode.
- Fullscreen view state management now remembers zoom/pan across transitions and tracks remembered states more reliably.
- One‑shot fullscreen‑fit override added for strip or masonry quick‑open operations.
- Refactored manga strip texture sizing and preload logic for improved display quality and responsiveness.

### Added

- Solo media probing service with image/video dimension caching.
- Mouse repeat support for manga long‑strip navigation.
- Configuration options for precise rotation steps and animation speed, plus related keyboard shortcuts.
- One‑shot fullscreen‑fit override command.
- Memory tracking enhancements for fullscreen view state.

### Changed

- Refactor solo media probing logic to improve display size calculations and texture handling.
- Update rotation configuration semantics to use step degrees and refine animation behavior.
- Refactor manga strip texture size calculations and enhance preload handling.
- Miscellaneous performance tweaks around manga strip preload logic.

### Fixed

- Various under‑the‑hood fixes and stability improvements related to the above features.

## [0.2.2] - 2026-03-08

### Highlights

- Extensive masonry and manga performance overhaul: smarter LOD, prioritized preload/visible workloads, larger VRAM cache, deferred off-screen work, and new timing metrics to diagnose frame spikes.
- Fullscreen/window transitions now use native Win32 maximize/restore animations across solo, masonry, and long-strip modes; state is preserved during round-trips and the title-bar button behaves correctly.
- UX polish including retained placeholders, last-solo-item memory, improved zoom anchoring, consistent GotoFile/fullscreen toggles, and a self-healing masonry placeholder system.
- Metadata cache optimizations reduce repeated filesystem probes and eliminate first‑paint blocks; masonry layout warms progressively in the background.
- Various bug fixes for blurry tiles, stalled zoom, texture upload churn, scrollbar-edge zoom stalls, configuration behavior, and masonry navigation jitter.

### Changed

- Manga and masonry LOD automatically adapts to fit, density, and screen size instead of exposing manual quality knobs.

### Added

- New `fullscreen_native_window_transition` INI option for choosing between native animations and instant snaps.

## [0.2.1] - 2026-03-06

### Highlights

- Added retained media placeholders so the current image or video frame can stay visible while replacement media or layout-target textures are still loading.
- Fixed masonry rendering for extreme aspect-ratio images so very tall and very wide media keeps its original proportions instead of stretching to fill capped masonry slots.

### Added

- Retained placeholder management for solo-view navigation and strip or masonry transitions, including entry placeholders that keep the currently focused media visible while the destination view warms its textures.

### Fixed

- Fullscreen and floating next or previous navigation now keeps the current media completely stationary while the next item loads, then swaps immediately once the replacement frame is ready.
- Opening a page from masonry mode or manga long-strip mode into solo fullscreen now applies the fullscreen fit immediately to the retained placeholder, avoiding the brief zoomed-in flash before the final image appears.
- Masonry mode now fits extreme panoramas and long-strip images inside each masonry slot using the source aspect ratio, even when that leaves extra padding around the media.
- Masonry texture retry and preload quality now track the actual fitted on-screen draw size instead of the slot width alone, which reduces blur on very tall and very wide thumbnails.
- Corrected mouse-scroll handling so wheel movements are now consistent across views and respect user-configured acceleration settings.

## [0.2.0] - 2026-03-06

### Highlights

- **New masonry mode for quick image discovery.** Added a tile/grid-style layout with stable column placement, pointer-anchored zoom behavior, preserved visual focus during layout switches, and smoother scrolling in dense folders.
- Introduced async media loading with a Tokio-backed runtime and dedicated load coordinators for images and videos.
- Added metadata and directory indexing systems to reduce repeated probing and improve navigation responsiveness.

### Added

- Masonry mode capabilities optimized for quick folder scanning and image discovery, including configurable row density/zoom behavior, hover-driven video autoplay, autoplay resume delay, and metadata preloading.
- Spatial indexing and viewport virtualization improvements (including the `rtree` backend) for faster visible-item queries.
- New modules for async/runtime and performance infrastructure: `src/async_runtime.rs`, `src/media_index.rs`, `src/metadata_cache.rs`, `src/perf_metrics.rs`, and `src/manga_spatial.rs`.
- Baseline benchmarking scaffold at `benches/perf_baseline.rs` for performance regression checks.

### Changed

- Manga loading/caching pipeline was reworked for higher throughput, with staged decode behavior, thumbnail caching, and better cache reuse/eviction behavior.
- GIF playback and video handling were refined with improved frame queueing, seek policy controls, and more robust dimension probing.
- The default config template location is now `assets/config.ini`, and migration behavior for legacy config paths was updated.
- The default manga virtualization backend is now `rtree`.
- Single-instance file handoff and wake-notification behavior were improved for faster open-to-display latency.

### Fixed

- Multiple masonry stability issues during rapid navigation/zoom/layout changes (stale completion handling, settling logic, and dirty-state churn).
- Fullscreen/navigation edge cases, including title-bar integration behavior and keybinding consistency updates.
- Documentation/workflow polish for performance comparison and release automation.

## [0.1.0] - 2026-02-02

### Added

- Initial public release of Rust Image & Video Viewer for Windows 10/11.
- QuickLook-style, minimal media preview experience focused on very fast open/view/close workflows.

### Features

#### Viewer UX

- Borderless floating window with smart initial sizing (100% zoom or fit-to-screen for large media).
- Fullscreen mode with `F`, `F12`, or middle-click toggles.
- Auto-hide top controls and bottom overlays with configurable hide delays.
- Drag-and-drop file opening and CJK filename support.
- Single-instance mode (configurable) for reusing one window when opening new files.

#### Image Viewing

- Mouse-wheel zoom with cursor-follow behavior.
- Left-button drag panning.
- 90° image rotation with keyboard shortcuts.
- Double-click reset/fit behavior depending on window mode.
- Per-image fullscreen view state memory for zoom/pan/rotation.

#### GIF & Video Playback

- Animated GIF playback with timing-aware frame updates and scrubbing.
- Video playback via GStreamer with play/pause, seek, mute, volume, and loop support.
- Auto-hide video controls and persisted volume/mute behavior.
- Video thumbnail support in manga strip mode.

#### Manga Reading Mode

- Long-strip folder view with smooth inertial scrolling.
- Ctrl+wheel zoom, drag panning, arrow-key/page navigation, and Home/End jumps.
- Parallel, priority-based preloading for large folders.

#### Configuration & Customization

- Full INI-based customization for settings, shortcuts, video options, and image quality filters.
- Runtime config stored in `%APPDATA%\rust-image-viewer\config.ini`.
- Legacy migration support for `rust-image-viewer-config.ini` and `setting.ini`.
- Bundled default template at `assets/config.ini`.

#### Format Support

- Images: JPEG, PNG, WebP, GIF (including animated), BMP, ICO, TIFF.
- Videos: MP4, MKV, WebM, AVI, MOV, WMV, FLV, M4V, 3GP, OGV.
