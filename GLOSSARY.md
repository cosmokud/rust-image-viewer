# Rust Image Viewer — Glossary and Agent Handoff

Windows 10/11 image and video viewer in Rust 2021 (`rust-version = "1.99"`, `eframe`/`egui`/`egui-wgpu` 0.37 on `wgpu` 30.0 and `winit` 0.30, `gstreamer` 0.23 against the bundled 1.28.9 runtime): one window opens a file fast, steps to its neighbours, browses folders in fullscreen **Long Strip**, **Masonry** and **Gallery** layouts, and plays video through GStreamer. One process, one synchronous UI thread, and bounded background pipelines for decoding, probing, caching and window transitions.

This file is the handoff vocabulary for agents. `README.md` and `docs/` are the user's side, `ARCHITECTURE.md` is the engineering ground truth (`v0.5.9`, `27c36b3`). **When this glossary and the code disagree, the code wins**; fix the glossary in the same change.

## 0. Reading order and conventions

1. Read `GLOSSARY.md` (this file) for the vocabulary, the dangerous collisions, and what a config key or label actually means.
2. Read the `ARCHITECTURE.md` section named in an entry (`_See_: §N "Section Title"`) before changing behaviour — the file has one section per subsystem; you do not need the whole file.
3. Read the actual source module listed next to the symbols. `ARCHITECTURE.md` explains why and in what order; `src/` is the final answer.
4. Check `docs/configuration.md`, `docs/shortcuts.md`, `docs/diagnostics.md`, `docs/troubleshooting.md` for user-visible labels and keys; `README.md` is the overview.

Notation:

- `snake_case` = a preset `.ini` key or a code identifier (the entry says which).
- **Title Case** = a UI/tab/menu label (e.g. "Edge navigation", "Exact .ASS rendering").
- `PascalCase` = a Rust type/enum (`ImageViewer`, `MangaLayoutMode`, `VideoSurfaceKey`).
- `app/mod.rs` = module relative to `src/` (entries write `src/app/mod.rs` in full for grep) unless it starts with another root (`assets/`, `docs/`, `scripts/`, `packaging/`, `.github/`, `LICENSES/`).
- `_Avoid_`: misleading synonyms. Do not use them in code, comments, docs, or commit messages; they hide real distinctions.
- `RESTART` = `Applies::Restart`: the setting is read only at startup and needs a relaunch. Exactly four keys have it: `startup_window_mode`, `single_instance`, `vsync`, `metadata_cache_max_size_mb`.

**The most dangerous collisions in this codebase:**

- **Floating Solo** (`Mode::FloatingSolo`) vs **Solo Fullscreen** (`Mode::FullscreenSolo`) vs **Strip** (`Mode::Strip`), and separately **Borderless fullscreen** vs **Windowed fullscreen** (`FullscreenMode`). "Fullscreen" alone is overloaded: `Mode::is_fullscreen()` is true for `Strip` too, and `startup_window_mode` (`floating`/`fullscreen`) is only the launch preference.
- **Long Strip** vs **Masonry** vs **Gallery**: Gallery is a real third `MangaLayoutMode` that shares masonry code (`is_masonry()` is true for it, `is_true_masonry()` is false). Legacy `gallery_*` keys are deprecated aliases for canonical `masonry_*` actions, not "Gallery layout only" bindings. The **Stash gallery** is a different UI.
- **Stash** (persisted list, `stash.tsv`) vs **Marked Files** (`marked_files`; the same set as stash entries during a session) vs **Stash selection** (`StashState.selection`, the tiles highlighted inside the Stash window) vs **Clipboard Copy/Cut** (`prepared_clipboard_paths`, paths written to the system clipboard as CF_HDROP).
- **Preset** (`presets/<name>.ini`) vs built-in **`default.ini`** (read-only, regenerated, byte-identical to render output) vs **`user.ini`** (the default user preset) vs **`state.ini`** (`[State]` runtime state only) vs legacy **`config.ini`** (migration template only; never live config).
- **Decoded RAM cache** (`decoded_image_cache`, moka, 768 MiB / skip > 256 MiB) vs **GPU texture caches** (`solo_image_texture_cache` 8 entries / 768 MiB; `MangaTextureCache` byte-budgeted by `texture_cache_vram_limit_mb`) vs **`metadata_cache.redb`** (dimensions/file type/animated/probe flags — **no thumbnails**) vs **`folder_travel_cache.redb`** (scroll positions) vs **image-metadata summary cache** (`SUMMARY_CACHE`, 128 entries in RAM).
- **Solo** (single-item: `FloatingSolo`/`FullscreenSolo`; `src/app/media/`, `src/app/solo/`) vs **Manga / Strip loader** (`src/app/manga/`, `src/manga_loader/` — "manga" in code means the multi-item strip subsystem, not manga file types; it serves Long Strip, Masonry and Gallery).
- **Thumbnail** (four distinct mechanisms: EXIF IFD1 preview, video `FirstFrame`, folder/modal cards, `UploadKind::*Thumbnail`) vs **Mipmap** (GPU mip chain) vs **LOD bucket** (15 target sides, 96..6144).
- **`WH_KEYBOARD_LL` swallow hook** (`windows_env::install_win_arrow_swallow`: Win+arrow chords only, active only while this app's own window has the foreground, and it also records numpad/modifier state) vs normal **egui/input shortcuts** (`src/app/input/`).
- **`select_area`** (Edge navigation: right-click in the outer 1/9 side zones goes previous/next and triggers black-bar actions) vs **`goto_file`** (Go to file: traverses the folder-navigation entry under the pointer). Both default to `mouse_right`; the `goto_file` folder-entry path is checked first.
- **Solo detour** (a strip → floating/solo excursion whose strip runtime caches are now suspended, not cleared) vs **Floating round-trip** (entering floating/solo and returning to the strip; kept warm since 0.5.9) vs **Fullscreen round-trip** (the titlebar restore from Solo Fullscreen exits to Floating Solo while remembering Solo Fullscreen).
- **Floating zoom stage** (`src/windows_zoom_stage.rs`, `src/app/floating_zoom.rs`: a native layered overlay only for floating-window wheel zoom) vs **Floating Solo** mode; `ZoomStageWindow` is not the main window.
- **Image metadata** (EXIF/IPTC/XMP/C2PA/ICC/MakerNotes parsed from the file) vs **persistent metadata cache** (`metadata_cache.redb` dimensions) vs **masonry folder metadata** (folder dimension snapshots in RAM) vs **Stash entry metadata** (`StashEntry`) vs **media index** (folder scan cache).
- **Filters**: `ImageFilter` (CPU resample: nearest/triangle/catmullrom/gaussian/lanczos3) vs `TextureFilter` (GPU sampler choice: nearest/linear) vs `ScalingFilterMode` (GPU shader mode) vs `ScalingPipelineTier` (fast/Lanczos3/Lanczos2) vs `D3dFilterMode`/`Nv12FilterMode`.
- **History**: undo/redo of file mutations (`src/app/history.rs`, 64-entry RAM) vs folder navigation back/forward (`src/app/folder/history.rs`, 256 entries) vs folder travel positions (`folder_travel_cache.redb`, persisted scroll offsets).

---

## 1. Process, window, and single-instance model

**Image Viewer (`rust-image-viewer`)**:
The whole product is one executable, one process, one UI thread and one main window (plus optional secondary native windows for Settings, Stash and detached dialogs). `src/main.rs` is only crate wiring (77 lines: `mod app; mod prelude;`, the module list, the optional `GLOBAL_ALLOCATOR: mimalloc::MiMalloc` under the `mimalloc-allocator` feature, and re-exports); `main()` lives in `src/app/bootstrap.rs`, the application state in `src/app/mod.rs` (`ImageViewer`), and the frame loop in `src/app/app_loop.rs`. `AppState` and `ImageViewerApp` do not exist.
_Avoid_: App state, main app object, viewer app
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/main.rs`, `src/app/bootstrap.rs`, `src/app/mod.rs`, `src/app/app_loop.rs`.

**UI Thread**:
The single synchronous `egui`/`eframe` 0.37 loop on `wgpu` 30.0 (`DX12` on Windows; `WGPU_BACKEND` can override via `Backends::from_env()`, and the instance flags strip `VALIDATION_INDIRECT_CALL` unless `WGPU_VALIDATION_INDIRECT_CALL=1`). `impl eframe::App::{logic, ui, clear_color}` runs every frame in a fixed order (§4): exit check, single-instance handoff, async-result polling, geometry, input, texture update, floating zoom stage, transition step, layout, draw, repaint schedule, diag/present. It never lists a directory, decodes an image, probes metadata, waits on GStreamer or writes cache files synchronously; those live on workers.
_Avoid_: Render thread, main loop, egui thread
_See_: §4 "Frame loop" in `ARCHITECTURE.md`; `src/app/app_loop.rs`, `src/app/bootstrap.rs`.

**`ImageViewer`**:
The viewer state struct in `src/app/mod.rs` with **443 named fields** — 434 unconditional plus 9 `#[cfg(target_os = "windows")]` (`pending_viewer_rect`, `pending_transition_screenshot`, `transition_cover_generation`, `transition_cover_request`, `zoom_stage_window`, `floating_zoom_session`, `floating_zoom_source_proxy`, `floating_zoom_last_pan_key`, `file_receiver`) — and **91 associated constants** in the second `impl ImageViewer` block (`src/app/mod.rs:1908`), plus three free consts above the struct (`FLOATING_LAYOUT_SIZE_TOLERANCE_PT = 2.0`, `PENDING_FLOATING_LAYOUT_TIMEOUT = 120 ms`, `PENDING_FULLSCREEN_LAYOUT_TIMEOUT = 120 ms`). Every method lives in a child module as its own `impl ImageViewer` block; the struct stays in `mod.rs` so the type is private to `app`, while cross-file fields are `pub(crate)` and reached through `use crate::app::*;`. `Default` loads config; `Drop` saves the active preset back.
_Avoid_: ViewerApp, AppState, window state
_See_: §2 "Codebase map" in `ARCHITECTURE.md`; `src/app/mod.rs`, `src/app/state.rs`.

**`ModeState` / `StashState`**:
`ModeState` (`src/viewer_mode.rs:146`) holds presentation-mode transitions and the titlebar latches (`titlebar_previous_mode`, `titlebar_pending_restore_layout`, `force_floating_layout_once`, `pending_fullscreen_layout`, `pending_maximized_layout`, `StripReturn`). `StashState` (`src/app/state.rs:704`) holds the Stash window's `entries: HashMap<PathBuf, StashEntry>` and its separate `selection: HashSet<PathBuf>`. Other owned state types (menus, modals, layouts, snapshots, coordinators, `SoloVideoUpgradeSync`) live in `src/app/state.rs`.
_Avoid_: App state, UI state bag
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/app/state.rs`.

**Background Workers and Coordinators**:
All non-UI work runs through latest-only coordinators and bounded queues: `MediaLoadCoordinator` and `SoloProbeCoordinator` (`src/app/state.rs`, loops in `src/app/workers.rs`), folder placeholder thumbnail workers, `WorkQueue` (`src/work_queue.rs`: a shared, re-keyable, droppable priority queue), the manga loader's dedicated `rayon::ThreadPool` of 1-6 below-normal threads plus its `manga-dimension-worker` OS thread (`src/manga_loader/ctor.rs`), `defer_large_drop`'s single `bg-large-dropper` thread (`src/manga_loader/types.rs`), the `metadata_cache` writer thread (`src/metadata_cache/writer.rs`), the scaling warm-up threads (`scaling-fast-warmup`, `scaling-heavy-warmup`), the `"startup-image-prewarm"` thread (`src/app/startup_prewarm.rs`), and the shared Tokio runtime (`src/async_runtime.rs`: `rt-multi-thread`, `sync`, `time`, **no `net`** since `27c36b3`, `.enable_io()` removed) used via `spawn_blocking_or_thread` with an OS-thread fallback. A newer request cancels or supersedes an older one.
_Avoid_: Thread pool, job queue, task manager
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/workers.rs`, `src/work_queue.rs`, `src/async_runtime.rs`.

**Single Instance**:
Windows-only handoff in `src/single_instance.rs`: a named mutex plus a namespaced socket forward. In `src/app/bootstrap.rs` it runs **only when a media file argument is present** — `FileReceiver::new()` and `single_instance::try_acquire_lock(config.single_instance, Some(file_path), callback)` return `SingleInstanceResult::Primary` (keep the `FileReceiver`, continue), `Secondary` (the path was forwarded to the primary; `return Ok(())` and exit) or `Disabled` (continue without a receiver). Gotcha: a bare launch (no file) skips the whole branch and never takes the lock, so two bare launches are two independent instances. Setting `single_instance` (default true, **RESTART**). On non-Windows `file_receiver` is always `None`.
_Avoid_: Instance mutex, second process, IPC guard
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/single_instance.rs`, `src/app/bootstrap.rs`, `src/app/exit.rs`.

**Window Model and `NativeOptions`**:
The window is undecorated (`with_decorations(false)`, `with_transparent(false)`): the app draws its own title bar, so there are no native decorations. `NativeOptions` sets `renderer: Wgpu`, `SurfaceConfig::LOW_LATENCY` (present mode from the `vsync` setting), a `native_adapter_selector` that only considers adapters able to present, adapter-resolution limits (`max_texture_dimension_2d`, 8192 fallback), `multisampling: 0`, `depth_buffer: 0`, `stencil_buffer: 0`, min inner size 48x48, pre-computed inner size and position, drag and drop on, and the icon from `build_app_icon()` (`src/app/ui/app_icon.rs`: on Windows it reads the icon resource already embedded by `build.rs` under `APP_ICON_RESOURCE = 1` via `LoadImageW`/`GetIconInfo`/`GetDIBits` — no second `include_bytes!` copy; non-Windows uses `include_bytes!("../../../assets/icon.ico")`; `build_fallback_icon` is the last resort).
_Avoid_: Frameless window, custom chrome flag, MSAA
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/app/bootstrap.rs`, `src/app/ui/app_icon.rs`, `build.rs`.

**Window Geometry**:
`src/window_geometry.rs` works in **physical pixels** and always asks the *window's own* display: display detection uses the window centre (not its top-left) so a straddling window belongs to the display holding most of it; fullscreen targets `rcMonitor`, maximize targets `rcWork` (keeps the taskbar); `clamp_into` keeps windows reachable on displays with negative coordinates by allowing overhang on any edge and pulling the window back only when it lies entirely outside the work area (size never changes). Dragging across mixed-DPI displays latches to the cursor and converts via inverse scale ratios (`src/app/window/layout.rs::track_display_scale_change`). Startup `ViewportBuilder` inner size/position values are **logical points** — feeding physical pixels there oversizes the window on scaled displays and pushes the title-bar buttons off screen. `target` rect helpers and `fullscreen_target_uses_work_area` live in `src/app/window/rects.rs`.
_Avoid_: Screen coords, monitor rect
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/window_geometry.rs`, `src/app/window/rects.rs`, `src/app/window/layout.rs`.

**Native Window Layer (`src/windows_env.rs`)**:
The one module allowed to call Win32 window APIs: registry `PATH` refresh (`refresh_process_path_from_registry`), covered transitions (opaque ghost + DWM cloak + reveal tracker), native maximize/restore (`request_native_maximize`), the native move loop (`start_native_window_drag`), final-rect DPI placement, Win+arrow chord redirection, scale-change subclassing, icon install, taskbar identity (`claim_taskbar_identity` → `SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID)`, matching the NSIS shortcuts' `ApplicationID::Set`), native frame theme (`set_window_dark_titlebar`), primary-mouse capture and synchronous cursor resync, decorations/corner removal (`remove_dwm_window_frame`), `park_window_offscreen`/`unpark_window_offscreen`, and `install_win_arrow_swallow`.
_Avoid_: Win32 helpers, native glue
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/windows_env.rs`, `src/window_geometry.rs`.

**`WH_KEYBOARD_LL` Swallow Hook**:
`windows_env::install_win_arrow_swallow()` installs **one** low-level keyboard hook (`WH_KEYBOARD_LL`) on the UI thread — a low-level hook only runs while the thread that set it pumps messages, and a separate thread of this process was tried and never received events. It swallows `Win+Left`, `Win+Right` and `Win+Up` only while this process owns the foreground window (`focused_app_window()` checks `GetForegroundWindow`'s PID against `GetCurrentProcessId`; `app_window_focused()`), Win is held and Shift is not; `Win+Down` and `Win+Shift+arrows` pass to the next hook. The press is consumed before the shell sees it, the release only if the press was. The same hook records `record_numpad_transition` state (using `LLKHF_EXTENDED` to tell numpad Enter/Divide apart) and modifier bits. It is **not** the normal shortcut path: egui/input shortcuts (`src/app/input/`) never pass through it, and `WM_SYSCOMMAND` maximize/restore and chord placement rewrite are separate (§12.4).
_Avoid_: Keyboard hook input, global shortcuts
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/windows_env.rs`, `src/app/input/numpad.rs`.

**Covered Transition**:
Every placement that can flash uses one pipeline (`src/windows_env.rs`, `src/app/window/display.rs`, `src/app/app_loop.rs`): floating↔fullscreen toggles in any mode, native maximize/restore, cross-monitor Win+Shift+arrow hops or DPI changes, and deferred floating resizes. Three cooperating parts: **the cover** (a reusable layered topmost click-through popup `RustImageViewerResizeGhost`; `set_pending_cover` hands it the last presented frame as an opaque top-down DIB, or a fullscreen→floating crop of the solo media quad; `post_window_rect` queues `WM_PLACE_RECT`; a missing screenshot becomes a solid background cover via `cover_required`), **the cloak** (`DWMWA_CLOAK` only after the cover is on screen and flushed with `DwmFlush`, and never while startup, exit or the floating zoom stage owns the cloak) and **the reveal tracker** (`TransitionCloakState`: a frame counts only when final for the new layout and the live window rectangle matches the target within 2 px; after `TRANSITION_PAINTED_FRAMES = 2` the main window is uncloaked underneath the still-covering ghost, which is hidden one painted frame or `GHOST_UNCLOAK_HOLD = 50 ms` later; a 250 ms `TRANSITION_CLOAK_CAP` and a generation-tagged 500 ms `WM_GHOST_DOWN` timer guarantee a reveal). Gated on `startup_window_shown`, `startup_window_cloaked`, `IsWindowVisible` and `DWMWA_CLOAKED`.
_Avoid_: Fade, cross-fade, transition animation
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/windows_env.rs`, `src/app/window/display.rs`, `src/app/app_loop.rs`.

**Deferred Layout**:
A posted placement (`pending_viewer_rect`) whose fit is not applied while the window is still moving: `pending_floating_layout` and `pending_fullscreen_layout` wait until the content rectangle reaches the target size (2 pt tolerance) or a 120 ms timeout expires, so the old zoom/render stays on screen instead of painting a small floating picture inside the still-fullscreen window. A floating double-click reset is deferred the same way. Fullscreen readiness checks the actual target rectangle (work area when natively maximized; work area for windowed fullscreen with a visible taskbar; whole display otherwise) *and* the outer window rectangle, so a same-resolution second monitor is told apart.
_Avoid_: Pending resize, layout queue
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/window/fullscreen.rs`, `src/app/app_loop.rs`.

**Floating Pre-distort Frame**:
One frame armed by a next/previous media swap in Floating Solo that changes the client size (`apply_floating_layout_for_media_swap`, `arm_floating_resize_pre_distort`, `draw_floating_resize_pre_distort_frame`): the new media fills the old-client surface media-only and the native rectangle is written before Present, so the compositor's non-uniform scale lands on the new media's target aspect and the next resized surface paints the same geometry. `floating_center_stable_outer_pos` keeps the resize centred on the window's centre instead of the old top-left. Skipped while a cover, deferred layout, native move, zoom stage, retained placeholder or hidden/startup window owns the frame.
_Avoid_: Resize hack, stretch frame
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/window/layout_apply.rs`, `src/app/ui/draw_image.rs`.

**Native Move Loop / Drag**:
A primary drag past the 4 px deadzone in a floating window hands the move to Windows' modal move loop (`start_native_window_drag` posts `WM_NCLBUTTONDOWN(HTCAPTION)` with signed cursor coordinates). Inside it, position-only `WM_WINDOWPOSCHANGED` steps are kept from winit, `WM_PAINT`/`WM_ERASEBKGND` are validated away while the window is only translated (a real `WM_SIZE` resumes them), and `WS_THICKFRAME` is filtered from `WM_STYLECHANGING` so winit cannot restore the sizing border / Aero Snap (`strip_thick_frame`, `refuse_snap_placement`). On exit the settled rectangle is recorded once and the left-button release winit would have posted is synthesized at the cursor.
_Avoid_: Window drag hack, titlebar drag
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/windows_env.rs`, `src/app/window/drag.rs`.

**Startup Reveal**:
The startup window is placed DWM-cloaked and uncloaked only when the decoded image has an uploaded texture and settled layout. `show_window_if_ready` (`src/app/window/startup.rs`) sets `startup_window_shown` and arms `StartupRevealState`; the reveal skips redundant `set_window_rect` (live rect already equals target) and `Visible(true)` (already visible) calls. Each later frame compares the live physical client size against the target (2 px) or egui's content rect in points (`STARTUP_REVEAL_SIZE_TOLERANCE_PT = 2.0`); `maybe_uncloak_startup_window` runs on the frame after a matching swap, with fallbacks `STARTUP_REVEAL_MAX_MISMATCHED_FRAMES = 3` and `STARTUP_REVEAL_TIMEOUT = 150 ms`. While cloaked, cover/ghost, layout clamping, autohide and pointer logic skip the window; the repaint scheduler forces `startup-uncloak` while cloaked and 16 ms `startup-preroll` until shown. `parked_reopen_reveal_state` arms the same state for a reopened parked viewer, and `src/app/ui/zoom.rs` waits for scaling-shader readiness within a 2 s budget.
_Avoid_: Window appear delay, fade-in, uncloak timer
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/app/window/startup.rs`, `src/app/solo/probe.rs`.

**Startup Prewarm**:
`spawn_startup_image_prewarm(file_path, &config, screen_size)` (`src/app/startup_prewarm.rs`) starts one detached `"startup-image-prewarm"` thread before the window exists. It probes the file once (header dimensions for pre-window sizing), then decodes the first image at the texture side the viewer will request (`ASSUMED_MAX_TEX_SIDE = 8192`); it writes no metadata cache and touches no GPU/GStreamer state. `init_viewer` registers the wake callback and seeds the RAM dimension memo; `load_media_internal` adopts the receiver (`start_image_load_or_adopt_prewarm`) or discards it; the pre-window sizing falls back to `(800, 600)`. First-frame extraction for video tiles has separate fixed waits — 1500 ms initial, 3000 ms post-seek, 2500 ms fallback, 8 s Paused `set_state` timeout.
_Avoid_: Warm-up decode, background preload
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/app/startup_prewarm.rs`, `src/app/media/solo_load.rs`.

**Secondary Viewports and Parked Viewer**:
Settings, Stash and detached confirmation / View Metadata windows are independent native viewports (`src/app/stash/draw.rs`, `src/app/settings/modal.rs`, `src/app/dialogs/window.rs`). Closing the viewer while secondary windows remain open **parks** it off-screen (`windows_env::park_window_offscreen`, which also DWM-cloaks it and gives it the tool-window style) instead of terminating the process. Reopening a file or activating a Stash item restores it instantly (`unpark_window_offscreen`) via `ImageViewer::show_viewer_window_if_hidden` (`src/app/exit.rs:123`, private helper `restore_parked_viewer_rect` at `:348`, fullscreen branch `:157-192`), `reveal_viewer_for_incoming_file` (`:333`), `parked_reopen_reveal_state` (`:16`), re-asserting the remembered physical rectangle for `VIEWER_PLACE_FRAMES = 4` because the move crosses displays and the OS answers with a DPI adjustment. Before parking, queued placements and an in-flight covered transition are cancelled (`cancel_viewer_placements_for_park`). Secondary windows persist positions in physical pixels and restore their normal rectangle before maximizing.
_Avoid_: Dialog window, popup window, reopen_into_fullscreen
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/exit.rs`, `src/windows_env.rs`, `src/app/stash/geometry.rs`.

**Fast Exit**:
`begin_fast_app_exit` (`src/app/exit.rs`) calls `hide_all_app_windows_for_exit` first: every top-level window owned by this process's UI thread is DWM-cloaked and `SW_HIDE`n, then one `DwmFlush`, so no teardown frame reaches the screen. It then sets `should_exit`, cancels the floating zoom stage, saves side-window geometry and discards runtime work; `should_short_circuit_frame_for_exit` makes the frame loop send close viewport commands and return before drawing. Verified exit also shuts the metadata-cache writer down through `request_metadata_cache_shutdown()` (`CACHE_WRITE_ACTIVE` drain).
_Avoid_: Clean shutdown, quit animation
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/exit.rs`, `src/app/app_loop.rs`, `src/metadata_cache/shutdown.rs`.

**Device Loss**:
`src/app/device_loss.rs` installs the `wgpu` device-lost / out-of-memory hook. The first `DeviceLost` or `OutOfMemory` uncaptured error writes `%TEMP%\rust-image-viewer\device-loss.log` with DXGI's `ID3D12Device::GetDeviceRemovedReason` (TDR, driver fault, refused allocation), the local/non-local VRAM budget and usage, and sets a flag the frame loop checks first — `device_lost()` closes the viewer instead of letting the first texture upload panic inside egui-wgpu under `panic = "abort"`. The chosen adapter, backend and DX12-ness are logged once as `[gpu]` at startup; `--probe-gpu` names the step that took the device down.
_Avoid_: GPU crash handler, adapter lost
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/device_loss.rs`, `src/app/decode.rs`.

---

## 2. Viewing modes and layout states

**`Mode`**:
What the viewer currently is (`src/viewer_mode.rs:41-44`): `Mode::FloatingSolo(MangaLayoutMode)`, `Mode::FullscreenSolo(MangaLayoutMode)`, `Mode::Strip(MangaLayoutMode)` — every mode carries the sticky layout. Predicates: `is_manga()` and `is_strip()` mean `Mode::Strip(_)` (`:77-83`, synonyms); `is_fullscreen()` is **not** `FloatingSolo` (`:85-87`) so it is true for `Strip` too; `is_solo()` is **not** `Strip` (`:89-91`) so it is true for both solo modes; `is_solo_fullscreen()` is `FullscreenSolo` (`:93-95`); `is_masonry()` is `is_manga() && is_grid()` (`:101-104`, includes Gallery); `is_true_masonry()` is `is_manga() && layout == Masonry` (`:106-108`); `is_gallery()` is `is_manga() && layout == Gallery` (`:110-112`). Transitions validate through `ModeState::transition(ModeEvent)` (`:146`, variants `:171+`); `viewer_mode.rs` only decides, effects stay in `src/app/`.
_Avoid_: Fullscreen mode, solo flag, layout mode
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`.

**Floating Solo**:
`Mode::FloatingSolo(layout)`: one item in a resizable, undecorated native window that remembers its position and size ceiling between files (`floating_mode_remember_position`), supports wheel/scroll zoom via the **Floating Zoom Stage** (a layered overlay), native titlebar-area drag/move, maximize/restore and `resize_border_size` (6 px default). Its view (#1) is snapshotted on entry (physical outer centre, inner size, pixels-per-point, exact zoom/target/velocity/offset/inside-window lock/size cap) and restored on a non-reset exit once the window reaches its target. Shell gestures: `mouse_right` edge zones and folder-entry traversal (`select_area` / `goto_file`), Ctrl+right-click file menu, double-click reset zoom.
_Avoid_: Windowed mode, solo window
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/app/window/layout_apply.rs`, `src/app/floating_zoom.rs`.

**Solo Fullscreen**:
`Mode::FullscreenSolo(layout)`: one item in fullscreen. `is_fullscreen()` and `is_solo_fullscreen()` are true, `is_solo()` is also true (NOT Strip). Fullscreen covers the display according to `FullscreenMode` (`borderless` = `rcMonitor` including the taskbar; `windowed` = `rcWork` above a visible taskbar). Exits can either return to the layout that entered (strip return latch) or, via titlebar restore, to Floating Solo while remembering Solo Fullscreen (0.5.9, see **Titlebar Return Latch**). `fullscreen_reset_fit_on_mode_switch` (true) and `manga_long_strip_reset_fit_on_fullscreen_exit` (true) reset the fit on switches.
_Avoid_: Fullscreen mode, fullscreen solo window
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/app/window/fullscreen.rs`, `src/app/fullscreen/view_state.rs`.

**Strip / Manga Mode**:
`Mode::Strip(layout)`: multi-item fullscreen browsing, called "manga mode" in code (`is_manga()`), served by `MangaLoader` (`src/manga_loader/`) and `src/app/manga/` for **all three** layouts (`LongStrip`, `Masonry`, `Gallery`). The code prefix `manga_*`/`manga_loader` does not mean a manga file type, nor Long Strip only. `mode().is_fullscreen()` is true for Strip; `mode().is_solo()` is false.
_Avoid_: Manga files, gallery mode, multi-item view
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/manga_loader/loader.rs`, `src/app/manga/`.

**`MangaLayoutMode`**:
`MangaLayoutMode::{LongStrip, Masonry, Gallery}` (`src/viewer_mode.rs:8-12`), sticky across solo excursions. `is_grid()` is true for `Masonry | Gallery` (`:15-16`); `shows_preview_video_controls()` is true only for `LongStrip` (`:19-21`); `travel_layout()` maps both grid layouts to `FolderTravelLayoutMode::Masonry` and LongStrip to `LongStrip` (`:23-29`), which is why Gallery travel state is stored under the `masonry` travel key. The grid layout cache is keyed by layout kind (`masonry_layout_is_gallery`) so restoring Gallery with a cached Masonry layout invalidates it instead of reusing rects.
_Avoid_: Manga mode type, gallery flag
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/app/masonry/dim_cache.rs`.

**Long Strip**:
`MangaLayoutMode::LongStrip`: one vertical continuous column of pages sized by their aspect ratios (cumulative Y-offset layout, cached total height, tall pages tiled — §6.12); the focused video tile plays; `shows_preview_video_controls()` is true so its preview controls/seekbar show; shortcuts are the `manga_*` set (scroll/pan/zoom/fit/next/previous) plus the layout-independent keys. `flash_`/`gallery_`-style names are not used for it.
_Avoid_: Webtoon mode, vertical mode, manga scroll
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/layout_height.rs`, `src/app/manga/scroll.rs`, `src/manga_loader/constants.rs`.

**Masonry**:
`MangaLayoutMode::Masonry`: a fullscreen grid of fixed-aspect rows (`masonry_items_per_row` 5 default, `masonry_items_per_row_max` 10 default; the min ≤ max cross-guard clamps them), with folder dimension warm-up, deferred layout invalidation while moving and a visible-only quality refine pass after settle. Its shortcuts are the `masonry_*` set.
_Avoid_: Grid, gallery, tiled view
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/masonry_layout.rs`, `src/app/manga/masonry_lod.rs`, `src/app/masonry/dim_cache.rs`.

**Gallery (layout)**:
`MangaLayoutMode::Gallery`: a first-class third layout, not a legacy alias. It shares the masonry scrolling/dimension code (`is_masonry()` is true, `is_true_masonry()` is false) but is its own layout value and cache key. Distinguish it from the **Stash gallery** (the Stash window's tile grid) and from **legacy `gallery_*` keys** (deprecated aliases for canonical `masonry_*` shortcut/preset keys such as `gallery_pan` → `masonry_pan`, `gallery_goto_file` → `masonry_goto_file`, `gallery_freehand_autoscroll`, `gallery_mark_file`, `gallery_toggle_mark_file`, `gallery_pan_*`; see `deprecated_gallery_alias` in `src/settings_registry/presets.rs`).
_Avoid_: Gallery mode aliases, gallery-only binding
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/settings_registry/presets.rs`, `src/app/stash/draw.rs`.

**Titlebar Return Latch (`TitlebarToggleReturnMode` / `StripReturn`)**:
The 0.5.9 (`b594648`) state that keeps Solo Fullscreen across a floating detour. `TitlebarToggleReturnMode::{Fullscreen, Manga(MangaLayoutMode)}` (`src/viewer_mode.rs:33-37`); `StripReturn { layout, button_only }` (`:139-143`) with `strip_return_layout()` (`:269-271`), `set_strip_return_layout()` (`:273-278`), `clear_strip_return()` (`:280-282`), `return_mode_for_fullscreen_toggle()` (`:284-289`, `None` when `button_only`), and `current_titlebar_return_mode()` (`:291-303`: `Fullscreen` for any non-manga mode even if a strip-return context is latched, `Manga(layout)` only in `Mode::Strip`). `preserves_strip_return_on_fullscreen_toggle(&self, entering_fullscreen, toggled_from_titlebar)` (`src/app/window/fullscreen.rs:139-150`) is true only when leaving fullscreen via the titlebar from Solo Fullscreen with a latched `strip_return_layout`: titlebar restore exits to Floating Solo, remembering Solo Fullscreen; maximizing again re-enters `FullscreenSolo` instead of the strip; the strip-return latch stays for an explicit right-click/layout-button return; a shortcut toggle clears the strip return only when leaving fullscreen.
_Avoid_: Restore latch, titlebar memory, solo detour flag
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/viewer_mode.rs`, `src/app/window/fullscreen.rs`.

**Solo Detour / Floating Round-Trip**:
Two names for the strip ⇄ single-item excursion. Since 0.5.9 (`51cff7b`), a strip → floating/solo toggle always calls `manga_suspend_runtime_for_solo_fullscreen()` (`src/app/app_loop.rs:520-529`) — 0.5.9 suspends, never clears, every strip layout's runtime cache (`src/app/manga/strip_return.rs:52-61`) and calls `mark_masonry_runtime_cache_resident()` (`src/app/files/mark_selection.rs:103`) to record that the cache belongs to the exact folder list. Strip entry (`src/app/manga/hit_test.rs:100-175`) captures `strip_entry_placeholder_path` and `preserved_strip_cache = has_resident_masonry_runtime_cache()` (`src/app/media/swap.rs:9`), refreshes the list only if the path is missing, the directory changed or there is no preserved cache, re-arms the entry placeholder and skips `loader.prime_dimension_cache` when the preserved cache already has exact dimensions. The test is `long_strip_floating_roundtrip_preserves_cache_and_entry_placeholder` (`src/app/tests.rs:11077`). "Floating round-trip" is the returning half of the same excursion.
_Avoid_: Cache clear, mode reset, solo detour clear
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/strip_return.rs`, `src/app/manga/hit_test.rs`, `src/app/app_loop.rs`.

**`FullscreenMode` (Borderless vs Windowed)**:
`FullscreenMode::{Borderless, Windowed}` (`src/config/types.rs:104-112`), config key `fullscreen_mode`, default `borderless` (`src/config/defaults.rs:28`). It says *how* fullscreen covers the display: `Borderless` = the whole display (`rcMonitor`, can cover the taskbar); `Windowed` = the work area (`rcWork`, sits above the taskbar unless it auto-hides). `fullscreen_target_uses_work_area` = `config.fullscreen_mode == FullscreenMode::Windowed` (`src/app/window/rects.rs:15-16`). "Borderless" also describes the undecorated native window itself; in `FullscreenMode` it means taskbar-covering fullscreen.
_Avoid_: Fullscreen style, borderless window mode
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/types.rs`, `src/app/window/rects.rs`.

**`StartupWindowMode`**:
`StartupWindowMode::{Floating, Fullscreen}` (`src/config/types.rs:97-102`), config key `startup_window_mode` (default `floating`, `src/config/defaults.rs:109`, **RESTART**). It is only the launch preference — not the same thing as `FullscreenMode` and not the same as `Mode::is_fullscreen()`.
_Avoid_: Launch mode, start fullscreen
_See_: §3 "Startup to first paint" in `ARCHITECTURE.md`; `src/config/types.rs`, `src/app/bootstrap.rs`.

**Fullscreen View State**:
Per-image view memory (`FullscreenViewState` `src/app/state.rs:1231`, `FloatingFullscreenViewState` `:1251`, stored via `src/app/fullscreen/view_state.rs` keyed by path): zoom, pan, rotation/flip and fit, saved only after explicit interaction. It is RAM only and opt-out via `fullscreen_remember_view_state_in_ram` (default true). Rotation/flip state lives in `src/app/fullscreen/orientation.rs`, Long Strip reset in `long_strip.rs`.
_Avoid_: Zoom memory, camera state
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/fullscreen/view_state.rs`, `src/app/state.rs`.

**Stash Window and Stash Gallery**:
A dedicated secondary native viewport titled `STASH_WINDOW_TITLE = "Stash"` (`src/app/stash/open.rs:10`), opened from the title-bar menu. Fixed tile sizing and pinned gaps keep geometry stable during resize; it has its own command bar (with hover text above the buttons, `stash_toolbar_tooltip`, reserving `STASH_COMMAND_BAR_TOP_MARGIN = 36` pt at the top), a square **Stash gallery**, a collapsible details column (`src/app/stash/details.rs`), hover video preview (`src/app/stash/preview.rs`, one video at a time), right-click `StashMenuEntry` menu (`src/app/stash/menu.rs`), keyboard navigation (`src/app/stash/nav.rs`), rubber-band/click/Ctrl+A selection (`selection.rs`) and drag-and-drop. Not a modal, and its "gallery" is not `MangaLayoutMode::Gallery`.
_Avoid_: Stash dialog, marked files window, gallery mode
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/stash/draw.rs`, `src/app/stash/open.rs`.

**Settings Window**:
A separate `egui` viewport (`draw_settings_modal` in `src/app/settings/tabs.rs`; the window itself `modal.rs`, rows `rows.rs`, widgets `widgets.rs`, values `values.rs`, presets panel `presets.rs`, actions `actions.rs`, right-click row menu `row_menu.rs`), searchable, with live apply. Tabs (`SettingsTab`): General, Appearance, ZoomScroll, Motion, Autoscroll, Window, Files, Image, Video, Performance, Shortcuts — 201 rows declared in `src/settings_registry/table.rs`. The Files tab also has one action that is not a preset value: **Set as default app** (`register_supported_file_associations` in `src/app/platform.rs`: ProgIds `RustImageViewer.Image`/`Video`/`Raw` under `HKCU\Software\Classes` plus each extension's `OpenWithProgids`, then `SHChangeNotify(SHCNE_ASSOCCHANGED)`).
_Avoid_: Preferences dialog, options window
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/settings/tabs.rs`, `src/settings_registry/table.rs`.

**Help Tab**:
The shortcut help tab (`src/app/help/tab.rs` body, `labels.rs` key/action labels, `mod.rs` re-exports) rendered from the same action/registry data as the settings rows; `src/app/dialogs/exit.rs` holds the human-readable key names shown in the shortcut help.
_Avoid_: Shortcuts window, manual
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/help/tab.rs`, `src/app/dialogs/exit.rs`.

**View Metadata Window**:
The detached window (`src/app/dialogs/metadata.rs`) opened by the View Metadata action: one card per present metadata standard (EXIF/IPTC/XMP/C2PA/ICC/MakerNotes), raw vs display dimensions, active transforms and a copyable plain-text report. It reads `ImageMetadataSummary` through `SUMMARY_CACHE` (per path + file identity + options mask) and refreshes live when a `metadata_*` toggle changes.
_Avoid_: EXIF window, info dialog
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/app/dialogs/metadata.rs`, `src/image_metadata/cache.rs`.

**Folder-Jump Loading Card**:
After `solo_navigation_loading_delay_ms` (default 500 ms), a full-screen card (`Loading folder…`, the folder name, `Scanning images and videos`, a spinner and **Back**) is drawn while a Gallery/Masonry folder scan is still running. `PendingFolderNavigation` (`src/app/folder/loading.rs`) holds the scan's receiver while the previous folder stays fully rendered; Back or Esc drops the request and leaves folder, list, selection, scroll and breadcrumb history untouched; a late result is discarded because every new jump clears the previous receiver. Address-bar file opens stay synchronous (`navigate_to_breadcrumb_directory_sync`).
_Avoid_: Folder spinner, loading dialog
_See_: §4 "Frame loop" in `ARCHITECTURE.md`; `src/app/folder/loading.rs`, `src/app/folder/scan.rs`.

**Breadcrumb Bar**:
The fullscreen-strip bar under the title bar (`show_breadcrumb_bar` persists its visibility): back/forward/up, clickable path segments, per-segment child-folder popups with their own persistent ids, drive roots. Folder navigation history is bounded (`FOLDER_NAVIGATION_HISTORY_MAX_ENTRIES = 256`, `src/app/mod.rs:2113`; popup shows 10 entries `:2115`; labels trimmed to 3 segments `:2117`; 220 ms hover grace `:2119`). A folder jump stores the travel position plus a masonry metadata snapshot.
_Avoid_: Address bar, path bar
_See_: §4 "Frame loop" in `ARCHITECTURE.md`; `src/app/folder/breadcrumbs.rs`, `src/app/folder/history.rs`.

**Title Bar Chrome and Copy Menu**:
The app's own title bar (no native decorations) with its button zones/drag handles (`src/app/ui/titlebar.rs`, `titlebar_layout.rs`) and the update chip reserved before layout (`update_chip_width()`). Right-clicking chrome text opens a Copy menu (`src/app/ui/chrome_text.rs`): `Copy` on a title-bar text segment, `Copy Path` / `Open Path` on the file name and on a crumb's folder. The bar is deliberately not egui-selectable; it records each segment's rect and text as it draws, runs click/drag detection itself (double/triple-click still come from egui gestures) and keeps character ranges. `copy_path_separator` (`forward_slash` default, or `native`) decides the separator `Copy Path` writes. `window_title_show_full_path` (`auto`/`true`/`false`) controls the window title text.
_Avoid_: Native title bar, toolbar text
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/ui/titlebar.rs`, `src/app/ui/chrome_text.rs`.

**Bottom Overlays and Chrome Hiding**:
`update_bottom_overlays_visibility` (`src/app/video/tracks.rs`) decides per frame what is visible; `latch_bottom_overlays_hidden` (`src/app/ui/overlays.rs`) runs on every mode transition and on `toggle_strip_mode` so a switch never reveals the overlays by itself (the triggering pointer position is remembered until the pointer leaves it); video loads never open the seekbar. `controls_hide_delay` (0.5 s default) hides the title bar, `bottom_overlay_hide_delay` (0.5 s) hides bottom overlays, `cursor_idle_hide_delay` (3 s) hides the cursor; `MEDIA_SLIDER_WHEEL_GUARD_DURATION = 500 ms` (`src/app/mod.rs:2128`) keeps a slider drag from being stolen by a zoom action. `show_loading_spinners` (true) gates spinners; Solo navigation shows a spinner + `Loading next image/video...` pill after `solo_navigation_loading_delay_ms` (500 ms) at `solo_navigation_loading_overlay_opacity` (33%); tile play glyphs fade with `manga_play_button_opacity` (33%).
_Avoid_: Controls visible flag, seekbar latch
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/ui/overlays.rs`, `src/app/video/tracks.rs`.

**Solo Media Error Card**:
`draw_solo_media_error` (`src/app/ui/draw_image.rs`) paints the centered `X` plus the real decode/playback text (verbose, selectable, Copy button) when Solo media fails; the missing-GStreamer notice is reserved for when GStreamer genuinely is not installed. The card is a `ScrollArea` with its own `solo_error_panel_rect`, which splits input: inside it left-click select, drag-select, wheel scroll and Ctrl+C belong to the text, while right-click still runs the normal Solo zones.
_Avoid_: Error popup, failure toast
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/ui/draw_image.rs`.

**Floating Zoom Stage**:
The zero-flicker wheel zoom for Floating Solo (`src/app/floating_zoom.rs` maths, `src/app/window/floating_zoom_driver.rs` per-frame `FloatingZoomSession`, `src/windows_zoom_stage.rs` `ZoomStageWindow`): one reusable `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` popup above `main_hwnd`, DWM transitions disabled, ignoring `WM_DPICHANGED`. `FloatingZoomState` captures `centre` once, chases `toward_w` with an exact analytical critically damped spring in log-width space (`FLOATING_ZOOM_SPRING_OMEGA = 30`), uses `per_notch = config.zoom_step ^ 13` (`FULLSCREEN_EQUIV_FRAMES_PER_NOTCH = 13`), grows the window to `cap_w` (Stage 1, cover-fit, no black bars) then grows window and picture with cursor-anchored zoom and free pan (Stage 2, `cap_w + 25%` home-return telescope). `ZoomStageWindow` resamples with a rayon-parallel 32.32 fixed-point bilinear filter into a premultiplied-BGRA DIB bucketed to 256 px capacity steps (`dib_capacity_bucket`), commits atomically with `UpdateLayeredWindow`, and paces commits through `dwm_composition_refresh_count` with `dwm_flush` fallback. `FloatingZoomSession` runs `Travelling` → `Settling`: frame 0 is committed before cloaking `main_hwnd`, the frozen media keeps painting so both flip-discard backbuffers hold the picture, `FLOATING_ZOOM_SETTLE_GRACE = 60 ms`, `FLOATING_ZOOM_SETTLE_TIMEOUT = 150 ms`, `FLOATING_ZOOM_SETTLE_HARD_TIMEOUT = 500 ms`, `FLOATING_ZOOM_UNCLOAKED_REVEAL_FRAMES = 2`, `evaluate_floating_zoom_settle` is a pure function, and input is handed back exactly once in seven resolved shapes (`handoff_zoom_stage_inputs`, `FloatingPrimaryDoubleClickState`, 12 px radius, synchronous `sync_main_window_cursor_pos`). `RIV_ZOOM_TRACE=1` logs every transition (process env only). Tests: 38 in `src/app/floating_zoom.rs` (1 ignored benchmark), 2 in `src/windows_zoom_stage.rs`, 1 in `src/app/window/floating_zoom_driver.rs`.
_Avoid_: Floating mode zoom, zoom window, preview overlay
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/floating_zoom.rs`, `src/windows_zoom_stage.rs`, `src/app/window/floating_zoom_driver.rs`.

---

## 3. Navigation, selection, marks, stash, and file mutations

**`MediaDirectoryIndex` (Directory Index)**:
`src/media_index.rs`: an `lru::LruCache` of scanned directories, 64 by default. A known directory mtime revalidates after **250 ms**; an unknown mtime uses **2 s**; a miss spawns a background `jwalk` scan anchored to the cached directory key (so folder-navigation entries do not trigger child-folder scans) while the UI keeps the current item navigable. `load_media_internal` resolves the same-folder list from it; on a miss it keeps a one-item list and starts the async scan. Next/previous in a folder therefore costs no directory rescan.
_Avoid_: Folder cache, file list cache
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/media_index.rs`, `src/app/media/load.rs`.

**Next / Previous Navigation**:
Solo next/prev/first/last and video stepping live in `src/app/navigation.rs` (`next_image`, `previous_image`, `first_image`, `last_image`), driven by the bindings `next_image` (defaults `arrowright, pagedown, mouse5`), `previous_image` (`arrowleft, pageup, mouse4`), `first_image` (`home`), `last_image` (`end`) and the strip-layout equivalents `manga_next_image`/`manga_previous_image` (`pagedown, mouse5` / `pageup, mouse4`) plus fit-page `manga_next_image_fit`/`manga_previous_image_fit` (`arrowright`/`arrowleft`). `videos_only_navigation` (true default) restricts steps to videos. In Solo, next/previous keeps the previous frame painted (or a playing video playing) until the next file is ready, and only after `solo_navigation_loading_delay_ms` (500 ms default) shows the spinner + `Loading next image/video...` pill. The media list is `ImageViewer.image_list` (plus `current_index`); folder-navigation entries are handled by `select_area` / `goto_file` (below) and `is_folder_navigation_entry_path`.
_Avoid_: Flip, page turn, step
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/app/navigation.rs`, `src/app/input/input.rs`, `src/app/ui/texture.rs`.

**`select_area` (Edge navigation)**:
Settings label **Edge navigation** (`select_area`, default `mouse_right`, `Action::SelectArea`). In Solo, a right-click in the outer ninth of the window (`side_zone = screen_width / 9.0`) goes previous (left) or next (right), and a right-click over the black bar runs `right_click_black_bar_action`; the center runs the normal toggle/back zone. It only fires when the `select_area` action actually uses `MouseRight` (`action_uses_binding`), and the `goto_file` folder-entry check is evaluated first. In Strip the layout-specific `manga_goto_file`/`masonry_goto_file` handles right-clicks instead.
_Avoid_: Right-click zone, edge pan, select mode
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/ui/texture.rs`, `src/config/actions.rs`, `src/settings_registry/table.rs`.

**`goto_file` (Go to file)**:
Settings label **Go to file** (`goto_file`, default `mouse_right`, `Action::GotoFile`); strip layouts have `manga_goto_file` and `masonry_goto_file` (both default `mouse_right`). In Solo it means "traverse a folder-navigation entry": when the current path is a folder-navigation entry (`is_folder_navigation_entry_path`) and the pointer is over the current media, right-click calls `traverse_folder_entry_path` and enters that folder (`src/app/ui/texture.rs:42-55`, `goto_bound_folder_traverse_requested`). In strip/masonry it is the item-open binding (`manga_layout_goto_file_action`, `strip_item_open_binding_triggered` in `src/app/input/bindings.rs`, `strip_item_open_uses_right_click` in `src/app/manga/autoscroll.rs`) that opens the hovered tile in Solo. Not the same action as `select_area` even though both default to `mouse_right`.
_Avoid_: Open file, click item, edge nav
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/ui/texture.rs`, `src/app/input/bindings.rs`, `src/config/actions.rs`.

**`MediaType` and Extension Tables**:
`MediaType` (image vs video) and the extension sets live in `src/image_loader/types.rs` (`SUPPORTED_IMAGE_EXTENSIONS`, `SUPPORTED_VIDEO_EXTENSIONS`); camera RAW extensions are `RAW_IMAGE_EXTENSIONS` in `src/image_loader/constants.rs`; the packager `file-associations` in `Cargo.toml` (also read by `file_association_groups` in `src/app/platform.rs`) must change with them. Directory entries are natural-sorted (`src/image_loader/sorting.rs`), Windows `.lnk` shortcuts to folders are resolved (`src/image_loader/shortcuts.rs`), and extension matching helpers live in `src/image_loader/extensions.rs`. `app_dirs`-style relative matching is not used for media types.
_Avoid_: File kind, extension list
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/types.rs`, `src/image_loader/constants.rs`, `src/app/platform.rs`.

**Marked Files**:
`ImageViewer.marked_files: HashSet<PathBuf>` (`src/app/mod.rs:331`) — the file set shown by the mark count chip and borders (`FileMarkVisual::{Preview, Marked, Copied, Cut}`, `src/app/state.rs:19-24`; `marked_file_border_rgb` default `94, 214, 255`). Toggled by `mark_file`/`manga_mark_file`/`masonry_mark_file` (Key rows, default `space`) with the `toggle_mark_file`/`manga_toggle_mark_file`/`masonry_toggle_mark_file` modifier (Modifier rows, default `ctrl`); `toggle_mark_for_index` (`src/app/files/marks.rs:139-159`), `mark_all_files`, `unmark_all_files` (`marks.rs:81-86`). **Stashing is marking:** `stash_remember_paths` (`src/app/stash/store.rs:179-196`) inserts into `stash.entries` and `marked_files` together; unmarking removes the path from the stash (`stash_forget_paths`, `marks.rs:146-151`); on startup `load_stash_from_disk` sets `marked_files = entries.keys()` (`store.rs:139`) — the stash outlives the process, the mark set does not.
_Avoid_: Selection, favorites, checked files
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/files/marks.rs`, `src/app/stash/store.rs`, `src/app/state.rs`.

**Stash**:
The persisted collection of file paths plus captured cheap metadata, stored at `<config dir>/stash.tsv` (`STASH_FILE_NAME`, `src/app/stash/store.rs:11`; header `# rust-image-viewer stash v1`, `:14`; `StashEntry { path, media_type, width, height, size_bytes, modified_secs }`, `:19-27`; `StashState.entries: HashMap<PathBuf, StashEntry>`, `src/app/state.rs:704-711`). Files themselves stay in place; removing an entry from the Stash never touches the file. Shown in the **Stash Window** (§2), not a modal. Do not confuse with the Recycle Bin (real deletion).
_Avoid_: Favorites, pinned files, saved list
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/stash/store.rs`, `src/app/stash/open.rs`, `src/app/state.rs`.

**Stash Selection**:
`StashState.selection: HashSet<PathBuf>` (`src/app/state.rs:713-714`): the multi-selection UI inside the Stash window (tiles outlined as chosen: click, Shift/Ctrl click, Ctrl+A, rubber-band drag; `src/app/stash/selection.rs`, `src/app/stash/nav.rs`). It is independent of `marked_files`. Bulk actions are `StashAction` (`src/app/state.rs:665-681`): `DeleteFromStash` labelled **Remove from Stash** (`:691`, tooltip `selection.rs:231`, removes from stash, file kept) vs `Delete` labelled "Delete" (`:697`, tooltip `selection.rs:235`, deletes the selected files to the Recycle Bin; history action `DeleteToRecycle`).
_Avoid_: Marked selection, stash marks
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/stash/selection.rs`, `src/app/state.rs`.

**Clipboard Copy / Cut / Paste**:
`FileClipboardOperation::{Copy, Cut}` (`src/app/state.rs:13-16`) and `prepared_clipboard_paths: HashMap<PathBuf, FileClipboardOperation>` (`src/app/mod.rs:333`) record which marked paths are on the system clipboard as copy or cut; the mark visuals are `FileMarkVisual::Copied` / `Cut` (`src/app/files/marks.rs:334-336`, `src/app/stash/selection.rs:43-48`). Copying/cutting writes the Windows shell file list (`write_shell_file_list_to_clipboard`, CF_HDROP via `clipboard-win`; `src/app/files/clipboard.rs:31-56`), adds the paths to `marked_files` + stash, and sets the prepared clipboard; `auto_unmark_after_paste` (default true) clears the marks after a successful paste (`src/settings_registry/table.rs:607-611`). The **Marked files** shortcut group (`table.rs:2381-2420`) has `marked_file_copy` (`ctrl+c`), `marked_file_cut` (`ctrl+x`), `marked_file_paste` (`ctrl+v`), `marked_file_delete` (`delete`), falling back to the current/hovered file when nothing is marked (`clipboard.rs:8-29`); Stash has `stash_copy`/`stash_cut` (`ctrl+c`/`ctrl+x`).
_Avoid_: Copy list, file clipboard state
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/files/clipboard.rs`, `src/app/state.rs`.

**Delete to Recycle Bin**:
Actual deletion goes through the `trash` crate to the Windows Recycle Bin (`src/app/platform.rs`, icons in `src/app/ui/icons.rs`); `confirm_delete_to_recycle_bin` (default true) gates the confirmation dialog. The history action is `HistoryAction::DeleteToRecycle`; undoing it verifies the items are still present in the Recycle Bin before restoring them. `StashAction::Delete` / `marked_file_delete` / the Stash `stash_delete_files` (`shift+delete`) are the roads that delete files; `StashAction::DeleteFromStash` / `stash_remove` (`delete`) only removes from the Stash list.
_Avoid_: Permanent delete, remove file
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/platform.rs`, `src/app/history.rs`, `src/app/files/clipboard.rs`.

**Undo / Redo History (File Mutations)**:
The in-memory file-mutation history: `undo_history: Vec<HistoryAction>` and `redo_history` (`src/app/mod.rs:359`, logic in `src/app/history.rs`) with `HISTORY_LIMIT = 64` (`history.rs:19`) — a **64-entry RAM undo** that does not survive a restart. Bound to `undo_file_action` (`ctrl+z`) and `redo_file_action` (`ctrl+y`). `HistoryAction::{DeleteToRecycle, DeleteFromStash, Rename}`; `HistoryDirection::{Undo, Redo}`; each redo entry is discarded when a new action is pushed. Separate from folder navigation history (`src/app/folder/history.rs`) and folder travel positions (`folder_travel_cache.redb`).
_Avoid_: Batches, snapshots, folder undo
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/history.rs`, `src/app/dialogs/history.rs`.

**Rename**:
Inline rename and the rename dialog commit path in `src/app/files/rename.rs` (dialog UI `src/app/dialogs/confirm.rs`); a completed rename records `HistoryAction::Rename` so `Ctrl+Z` renames it back. Renaming keeps the current selection/list entry in sync and never leaves the file half-renamed.
_Avoid_: Move, rename dialog only
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/files/rename.rs`, `src/app/history.rs`.

**Detached Confirmation Dialogs**:
Destructive file operations open detached, vertically resizable modal viewports (`src/app/dialogs/confirm.rs` for delete/rename, `history.rs` for undo/redo, `window.rs` for the shared detached native window, `exit.rs` for shortcut-help key names). They handle the native titlebar close button, `Esc` to cancel and `Enter` to confirm. The undo/redo confirmation and the View Metadata window also use `window.rs`.
_Avoid_: Modal alert, message box
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/dialogs/confirm.rs`, `src/app/dialogs/window.rs`.

**File Actions (Reveal / Open / Open With)**:
`src/app/files/location.rs` holds one path each for `reveal_path_in_file_explorer`, `open_path_in_default_app` and `open_path_with_shell_dialog` (`SHOpenWithDialog` with `OAIF_ALLOW_REGISTRATION | OAIF_EXEC`, modal to the viewer HWND). The shell picker is owned by the viewer, so `open_with_dialog_for_path` leaves fullscreen first and parks the path in `pending_open_with_path`; `drive_pending_open_with` retries each frame until the window is back (`OPEN_WITH_FULLSCREEN_EXIT_FRAMES = 3` maximum). The right-click file action menu content is in `src/app/files/menu.rs` and `src/app/ui/menu.rs`; Stash has `Open File Location`, `Open in Default App`, `Open With...` as its own `StashMenuEntry` group (`src/app/stash/menu.rs`).
_Avoid_: Shell open, context actions
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/files/location.rs`, `src/app/ui/menu.rs`.

**Asynchronous File-Size Probe**:
The title bar and dialogs must not call `fs::metadata` per frame; `src/app/files/size.rs` probes file sizes asynchronously, started from `load_media_internal` step 2, and `ensure_current_file_size_label` applies the result.
_Avoid_: File info query, stat
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/app/files/size.rs`, `src/app/media/load.rs`.

**Folder Placeholder Cards and Thumbnail Priority**:
`src/app/folder/browse.rs` renders folder placeholder cards, entry traversal and drive roots; thumbnail jobs run in the folder-placeholder workers (`src/app/workers.rs`, `src/app/dialogs/thumbnails.rs`). The draw path re-keys every card it paints to the top priority band ordered by screen position, `folder_placeholder_thumbnail_refresh_priority` demotes cards that stopped being painted and drops ones off screen longer than `FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_DROP_AFTER`. Placeholder thumbnails are **RAM only** (`modal_thumbnail_cache` / placeholder textures); nothing writes them to `metadata_cache.redb`.
_Avoid_: Thumbnail cache, preview tiles
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/folder/browse.rs`, `src/app/dialogs/thumbnails.rs`, `src/app/workers.rs`.

**External Drag and Drop**:
The window accepts dropped files (`with_drag_and_drop(true)`); a dropped file replaces the current media (starting a session when launched bare), and the Stash window accepts external drag-and-drop to add/move files (`stash_remember_paths` via `src/app/stash/open.rs:173`). Single-instance forwarding still wins: with a primary running and `single_instance` on, a second launch forwards its file path instead of opening a window.
_Avoid_: Drop target, import
_See_: §4 "Frame loop" in `ARCHITECTURE.md`; `src/app/app_loop.rs`, `src/app/stash/open.rs`.

---

## 4. Media loading and decode pipeline

**`load_media_internal`**:
The media open path in `src/app/media/load.rs` (`load_media` is the public entry). In order: (1) reset pending masonry metadata preload, clear any pending media load and video-thumbnail placeholder; (2) start an async file-size probe; (3) compose/truncate the window title; (4) determine `MediaType`; (5) optionally capture a placeholder texture of the currently visible media; (6) drop old textures/state, restoring the placeholder if the transition should stay visible; (7) reset or defer zoom/pan/rotation depending on whether a placeholder is retained; (8) resolve the same-folder list from `MediaDirectoryIndex` (on a miss keep a one-item list and start an async scan); (9) route into the image path or the video path — for an image, `start_image_load_or_adopt_prewarm` (`load.rs:461`; `src/app/media/solo_load.rs:291-320`) adopts the startup prewarm receiver when it matches and otherwise falls back to the worker load. The seeded dimension memo is preserved (`load.rs:43-47`) and re-seeded after `set_image_list` (`load.rs:338-343`); a superseded load clears `startup_prewarm_rx` (`load.rs:527,537`).
_Avoid_: Open file, load image, media open
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/app/media/load.rs`, `src/app/media/solo_load.rs`.

**Placeholder**:
A retained frame that keeps something meaningful on screen while the destination warms up. Sources in priority: a mode-switch placeholder captured when leaving strip/masonry; the currently visible solo frame when navigation should not flash blank; a cached video first-frame thumbnail while the live player starts; a decoded-image cache entry; during seamless video handoffs, the live texture itself. Code: `src/app/media/swap.rs` (capture/drop/freeze), `src/app/ui/texture.rs` (apply). The retained placeholder is never mutated in place: an upload allocates a fresh texture when the slot is the retained placeholder, a streamed-frame sentinel (`texture_frame == usize::MAX`), or a handle shared with `solo_image_texture_cache`. Its dimensions drive drawing, hit-testing, zoom math and the mode-switch camera; view state is not saved under an incoming path while it owns the camera; a completed still frame keeps it until `update_texture` uploads the new frame.
_Avoid_: Loading image, stale frame, thumbnail overlay
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/app/media/swap.rs`, `src/app/ui/texture.rs`.

**`LoadedImage` / `ImageFrame` / `FirstFrame`**:
`LoadedImage` (`src/image_loader/loaded.rs:35`, constructed in `constructors.rs` / `load.rs`) carries `Vec<ImageFrame>` + `current_frame`, `last_frame_time`, `original_width`/`original_height` and animation storage. `ImageFrame` (`src/image_loader/types.rs:89`) is one image/display frame with `delay_ms`. `FirstFrame` (`src/first_frame.rs:6`: `pixels, width, height, original_width, original_height, color_image`) is the lightweight RGBA payload shared by video thumbnails and cached image frames. Gotcha: `CachedDecodedImage.first_frame` is an **`ImageFrame`**, not a `FirstFrame`, despite the name (`src/app/cache_state.rs:36`).
_Avoid_: Image buffer, bitmap, frame payload
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/loaded.rs`, `src/image_loader/types.rs`, `src/first_frame.rs`.

**Static Decode (`decode_static.rs`)**:
`src/image_loader/decode_static.rs` loads a static image into `LoadedImage`. `LoadedImage::load_with_max_texture_side_and_options` (`load.rs:66-75`) takes a `prefetched_probe: Option<ProbedImage>` threaded through `decode_static.rs:64-70`; `decode_static.rs:213-262::apply_visual_metadata` applies XMP crop with the order orientation → crop → downscale, and with **no XMP crop** downscale → orientation (`:235-247`); ICC/XMP tonal adjustments still apply after downscale. Fast lanes ahead of the general path: EXIF IFD1 thumbnail (≤ 512 px), C `libwebp` (static WebP), optional `libjpeg-turbo` (`turbojpeg` feature), direct `zune-jpeg`/`zune-png`, then generic `zune-image` / `image` fallback. Rotation primitives live in `src/image_loader/rotate.rs` / `rotation.rs`; display-size math in `display.rs` and `screen_frame.rs`.
_Avoid_: Decoder, image open, pixel pipeline
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/decode_static.rs`, `src/image_loader/load.rs`.

**Zune Decode (`zune-image`, `zune-jpeg`, `zune-png`)**:
`zune-image` 0.5 handles the hot-path generic static formats `ZUNE_STATIC_EXTENSIONS = ["jpg", "jpeg", "png", "bmp", "psd"]` (`src/image_loader/constants.rs:34`; **webp was removed from it in `27c36b3`**) through `src/image_loader/zune.rs`. Direct fast paths (`dd61246`): `zune.rs:65-106` routes JPEG → `decode_static_jpeg_direct` (`:157`, `zune-jpeg`) and PNG → `decode_static_png_direct` (`:199`, `zune-png`) reading through the mmap `MediaBytes` / `open_media_bytes` reader (`src/image_loader/reader.rs:51-77`); unusual input falls back to generic `zune-image`. `zune-core` supplies decoder options/colorspace types. The `image` 0.25 crate (`webp`, `ico`, `tiff` features only) is the fallback path in `src/image_loader/image_decode.rs` (ico/tiff, static WebP fallback, icon decoding) — not the hot path.
_Avoid_: Zune codec, JPEG decoder
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/zune.rs`, `src/image_loader/image_decode.rs`, `src/image_loader/constants.rs`.

**`MediaBytes` / `reader.rs`**:
The media reader abstraction in `src/image_loader/reader.rs`: `MediaBytes` / `open_media_bytes` (`:51-77`) memory-map a file with `memmap2` (plus a buffered fallback for cases where mmap is unsuitable), and the same module buffers WebP animation data. Decoders read headers and pixels through it, so the direct JPEG/PNG fast paths avoid an extra copy.
_Avoid_: File handle, mmap wrapper
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/reader.rs`.

**`libwebp` Native Decode**:
`src/image_loader/webp_native.rs`: FFI to the C `libwebp` decoder (`libwebp-sys2` 0.2) that decodes and downscales a static WebP **inside the decoder** (`decode_static_webp`), dispatched first for static WebP at `src/image_loader/decode_static.rs:283-307` before the `image` fallback. Animated WebP is not this path; it uses `webp-animation` + `webp_stream.rs`.
_Avoid_: WebP decoder, image-webp
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/webp_native.rs`, `src/image_loader/decode_static.rs`.

**`turbojpeg` (optional feature)**:
The optional `turbojpeg` 1.5 dependency behind `--features turbojpeg` (`Cargo.toml` features: `turbojpeg = ["dep:turbojpeg"]`), compile-gated at `src/image_loader/decode_static.rs:296-301`, decoder in `src/image_loader/turbojpeg_decode.rs` with IDCT scaling. **Off by default**: `c114c00` enabled it by default with NASM SIMD and `db8d86c` reverted that (`[features] default = []`); `.cargo/config.toml` holds only optional local includes, rust-lld and `-C target-cpu=x86-64-v3`, no NASM/CMake config.
_Avoid_: libjpeg-turbo default, JPEG boost
_See_: §14 "Performance catalogue" in `ARCHITECTURE.md`; `src/image_loader/turbojpeg_decode.rs`, `Cargo.toml`.

**Camera RAW (WIC + pure-Rust preview)**:
`src/image_loader/wic_raw.rs` decodes camera RAW full-size through **system WIC codecs** — never a bundled decoder — so coverage is per-machine: the Microsoft Raw Image Extension (or a vendor codec) must be installed for a format, and an undecodable file becomes a decode error, not dropped media. Recognition is by extension and container header: TIFF-container RAWs need the extension to tell them from plain TIFF; signature-less containers (old Minolta MRW/MDC, Kodak fixed-format `.raw`, ARRI `.ari`) fall back to the extension alone. `src/image_loader/raw_preview.rs` extracts the maker's embedded JPEG preview in pure Rust (`zune-jpeg`) for grid/thumbnail requests, and when WIC cannot open the container at all (e.g. Sigma X3F) that embedded preview alone still renders. Extensions: `RAW_IMAGE_EXTENSIONS` in `src/image_loader/constants.rs`.
_Avoid_: RAW decoder, DNG engine
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/wic_raw.rs`, `src/image_loader/raw_preview.rs`.

**Decode Budget (`budget.rs`)**:
Header-derived allocation limits in `src/image_loader/budget.rs`. The configurable ceiling is `max_decode_megapixels` (`SettingKind::Int { min: 8, max: 1024, slider_only: true, hard_min: 1 }`, default **256 MP**; `src/config/defaults.rs:121`), published into an `AtomicU64` by `set_max_decode_megapixels`: the 8-1024 range bounds the **slider only** — the number box and a preset file accept any value ≥ `hard_min` and it is honoured, with `ABSOLUTE_MAX_DECODED_PIXELS = 1,000,000 MP` (`budget.rs:54`) as the backstop. `MIN_DECODE_ALLOC_BYTES = 256 MiB` (`:65`) is the floor of the header-derived `max_alloc`, whose ceiling is the setting itself (`4 x ceiling + 128 MiB` of decoder scratch; `MAX_DECODED_RGBA_SCRATCH_BYTES = 128 MiB`, `:58`; `DECODE_SCRATCH_ALLOWANCE_BYTES = 64 MiB`, `:62`). The ceiling check runs first, so a too-large file reports the ceiling rather than a memory problem. `DEFAULT_MAX_DECODED_PIXELS = 256 * MEGAPIXEL` (`:49`).
_Avoid_: Pixel limit, allocation cap
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/budget.rs`, `src/settings_registry/table.rs`.

**Large-Decode Gate (`large_decode.rs`)**:
`src/image_loader/large_decode.rs`: decodes whose header declares more than `large_decode_threshold_megapixels` (default **16 MP**, `Int { min: 8, max: 256, slider_only: true, hard_min: 1 }`) take a permit (`parallel_large_decodes`, default 1, `Int 1..2`, `MAX_PARALLEL_LARGE_DECODES = 2`) that yields to rayon (never parks, bounded wait) so a masonry sweep cannot hold several gigabyte-sized frames at once. A wait longer than `LARGE_DECODE_WAIT = 20 s` decodes anyway rather than failing the load. The threshold is one atomic read by both this gate and the memory guard, so everything at or below it stays fully parallel.
_Avoid_: Decode semaphore, big image lock
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/large_decode.rs`.

**Available-RAM Decode Guard (`memory_budget.rs`)**:
One `GlobalMemoryStatusEx` before an oversized decode (`src/image_loader/memory_budget.rs`): a file above the large-decode threshold that needs more than `DECODE_AVAILABLE_RAM_SHARE = 0.5` (`:45`) of the available physical memory is refused with a message naming the setting instead of thrashing the pagefile; `MIN_DECODE_ALLOWANCE_BYTES = 384 MiB` (`:49`) is the floor for that allowance (this 384 MiB has nothing to do with the 768 MiB decoded-image cache). Files below the threshold are never refused, and an unknown memory reading disables the guard rather than guessing. Toggled by `decode_memory_guard` (default true).
_Avoid_: RAM check, memory limit
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/memory_budget.rs`.

**EXIF IFD1 Thumbnail Fast Path**:
`src/image_loader/exif.rs`: when a static decode requests a side ≤ `MAX_EXIF_THUMBNAIL_TARGET_SIDE = 512` (`exif.rs:22`), `try_load_exif_thumbnail` (called at `decode_static.rs:167-186`) extracts the embedded EXIF IFD1 JPEG preview via `kamadak-exif` instead of decoding the full image; byte cap `MAX_EXIF_THUMBNAIL_BYTES = 512 KiB` (`:18`), minimum long side 32 (`:20`). It compares oriented aspect ratios and is bypassed when the primary image carries ICC, XMP override/adjustments or MakerNotes.
_Avoid_: Thumbnail extractor, JPEG preview cache
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/exif.rs`, `src/image_loader/decode_static.rs`.

**GIF**:
`src/image_loader/gif_decode.rs` uses `gif` + `gif-dispose` for frame decode and disposal. Frame counting/delays come from a block walk that skips pixel data instead of LZW-decoding every frame. GIFs under `GIF_FULL_DECODE_BUDGET_BYTES = 1 GiB` (`constants.rs:61`, estimated decoded size) stream like WebP: first frame immediately, the rest from a background worker into the same all-frames-in-RAM store, so seeking is a plain frame swap. Past that budget a sliding window (`GIF_FRAME_WINDOW_SIZE = 72`, `constants.rs:54`) keeps RAM bounded, prefetching the next window in the background. A corrupt GIF is marked unloadable immediately instead of being retried in strip/masonry. GIFs are **never served from `decoded_image_cache`**.
_Avoid_: Animation decoder, GIF cache
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/gif_decode.rs`.

**Animated WebP**:
Two phases in `src/image_loader/webp_stream.rs` + `webp_frames.rs`: decode the first frame for immediate display, then stream the rest over a bounded channel (`WEBP_STREAM_CHANNEL_CAPACITY = 96`, `constants.rs:48`) once the item is actually in use. Detection is memoized per file stamp so dense browsing does not re-probe the same file. Featured in Settings → Performance → Animation (`anim_hover_delay_ms`). Its playback timing helpers live in `src/app/media/animated.rs` / `webp_fps.rs`.
_Avoid_: WebP animation cache, frame streamer
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/webp_stream.rs`, `src/image_loader/webp_frames.rs`.

**APNG**:
`src/image_loader/apng.rs`: the same two phases as animated WebP. A chunk walk (no decoding) finds `acTL` before the first `IDAT` for detection and the declared frame count for the stream-plan budget; `zune-png` iterates the frames (poster excluded via `is_part_of_seq`) and this crate composites each rect onto a full-canvas buffer with its own rect-local blend/dispose handling — zune's built-in post-processing clears the whole canvas on BACKGROUND disposal. APNG came with 0.5.6.
_Avoid_: PNG animation, animated PNG decoder
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/apng.rs`.

**Shared Animation Interface and `anim_stream`**:
`src/image_loader/animation.rs` (`set_frame`, `position_fraction`, `current_delay_ms`, `update_animation`) works for GIF, animated WebP and APNG alike, which lets one seekbar serve all of them. Which formats stream is decided in one place: `src/image_loader/anim_stream.rs` (`animation_stream_kind` + the streaming dispatcher), keyed on each format's budget. In strip/masonry the focused animation prepares on a worker thread (`manga_anim_preps`), keeps its thumbnail until prep lands, parks at its current frame on focus loss / ±5-visible eviction / runtime-cache clear (`manga_anim_resume_by_path`, keyed by path), and resumes when refocused (`skip_frames`); entering Solo seeds the same frame as a pending resume and leaving Solo transfers the decoded frames to the manga entry (a one-frame stub stays in the Solo slot). `anim_hover_delay_ms` (default 0) gates prep/stream on focus stability; only a physically held keyboard scroll (`manga_keyboard_navigation_held`) delays prep.
_Avoid_: GIF engine, animation cache
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_loader/animation.rs`, `src/image_loader/anim_stream.rs`, `src/app/media/animated.rs`.

**Image Metadata Pipeline (`src/image_metadata/`)**:
One gated pipeline driven by `MetadataOptions` (`src/image_metadata/types.rs`): EXIF on by default; IPTC, XMP, C2PA, ICC and MakerNotes opt-in (`metadata_exif`, `metadata_iptc`, `metadata_xmp` + its `metadata_xmp_orientation`/`metadata_xmp_adjustments` sub-toggles which count only while XMP is on, `metadata_c2pa`, `metadata_icc`, `metadata_makernotes`), and disabled standards are never extracted. `extract.rs` pulls raw chunks from JPEG, PNG, WebP, GIF, TIFF-based RAW and ISOBMFF containers; `exif_parse.rs`, `iptc.rs`, `xmp.rs`, `c2pa.rs`, `icc.rs`, `makernotes.rs` summarize them into `ImageMetadataSummary`; `apply.rs` applies orientation, XMP crop/tonal adjustments and ICC-to-sRGB (`moxcms`) to display-ready pixels; `merge_wic_raw_fallback` fills missing enabled standards from WIC for RAW containers that hide metadata. Toggling any `metadata_*` row invalidates metadata, texture and layout caches and reloads active views (`src/app/metadata.rs:31`).
_Avoid_: EXIF reader, metadata parser
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_metadata/mod.rs`, `src/app/metadata.rs`.

**JPEG XL (removed)**:
JPEG XL support was removed in `27c36b3`: `zune-image`'s `jpeg-xl` and `webp` features were dropped (`["jpeg", "png", "bmp", "psd", "simd"]`), 52 packages left `Cargo.lock` (all `jxl-*`, `zune-jpegxl`, `brotli-decompressor`, …), and `ZUNE_STATIC_EXTENSIONS` no longer lists webp. Do not reintroduce a `.jxl` entry in extension lists or docs; if JXL support is ever wanted it needs a fresh dependency decision.
_Avoid_: JXL decoder, jxl-oxide
_See_: §14 "Performance catalogue" in `ARCHITECTURE.md`; `Cargo.toml`, `src/image_loader/constants.rs`.

**Solo Neighbour Probing**:
`src/app/solo/probe.rs`: `solo_wrapped_index_with_offset`, `build_solo_probe_offsets`, `schedule_solo_probe_window`, `poll_pending_solo_probe`, `preload_cached_solo_image_textures_for_current_neighbors` — depth from the current visible-item equivalent biased around the current index, neutral vs momentum depth (`SOLO_FULLSCREEN_PRELOAD_NEUTRAL_DEPTH = 6`, `..._MOMENTUM_DEPTH = 12`, texture-ready depths 2 / 4), momentum lingering for `SOLO_PRELOAD_MOMENTUM_LINGER = 1200 ms`; GIFs are skipped for the single-frame cache path; the coordinator is latest-only. Startup deferral (`dd61246`): `schedule_solo_probe_window` parks the request in `solo_probe_reschedule_pending` while `!startup_window_shown || startup_window_cloaked` (`probe.rs:189-200`), and `resume_deferred_solo_probe_after_reveal` (`probe.rs:173-185`, called from `src/app/window/startup.rs:213,241`) resumes it on reveal/uncloak.
_Avoid_: Preload, cache warmer
_See_: §5 "Solo media pipeline" in `ARCHITECTURE.md`; `src/app/solo/probe.rs`, `src/app/window/startup.rs`.

---

## 5. Video playback and subtitles

**GStreamer Runtime**:
Video uses the `gstreamer`, `gstreamer-video` and `gstreamer-app` 0.23 crates against the **GStreamer 1.28.9 (64-bit MSVC)** runtime the release installers bundle (`docs/troubleshooting.md:64`, `README.md:221`). `build.rs` delay-loads the GStreamer DLLs so image-only startup maps no video DLLs. `src/video_player/env.rs` infers the GStreamer prefix from the loaded DLL, searches `PATH` and common installs, prepends `bin`/plugin dirs, sets `GST_PLUGIN_SCANNER` and points `GST_REGISTRY` at a writable per-user path; `windows_env::refresh_process_path_from_registry()` runs at startup so a sanitized `PATH` still finds it. There is deliberately **no `gstreamer-audio` dependency**: audio is `playbin`'s own audio bin (`autoaudiosink` plus a `volume` element). `video_player::mark_ui_thread()` records the UI thread; every blocking GStreamer call goes through `src/video_player/gst_threads.rs::run_gst_with_timeout`.
_Avoid_: GST, video backend, media framework
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/env.rs`, `src/video_player/gst_threads.rs`, `build.rs`.

**`VideoPlayer`**:
The video player struct (`src/video_player/player.rs`) and its construction/init (`player_init.rs`, `create.rs`): `playbin3` with `playbin` fallback, `glib::filename_to_uri` for the URI, plus the audio bin. `create.rs` builds a player with decoder fallback; `new_with_keyframes` reuses a parsed keyframe index; `player_transport.rs` (play/pause, position/duration, volume-neutral reads), `player_volume.rs` (mute/volume), `player_tracks.rs` (audio/subtitle track enumeration and selection, `playbin3` + legacy), `player_frames.rs` (sampling frames, EOS, stall detection, restart, shutdown), `properties.rs` (optional-property helpers), `bus_errors.rs` and `control.rs` (control commands, state targets, events, control queue), `format.rs` (`format_duration`), `labels.rs` (track labels, subtitle font fallbacks), `types.rs` (`SeekMode`, `TrackInfo`, `SubtitleSelection`, `VideoFrame`).
_Avoid_: Player thread, media player object
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/player.rs`, `src/video_player/player_init.rs`, `src/video_player/create.rs`.

**Video Pipeline (zero-copy and fallbacks)**:
`player_init.rs` builds the pipeline. On Windows with the `wgpu` DX12 backend, full-resolution playback prefers `d3d12upload -> d3d12convert -> appsink` (`video/x-raw(memory:D3D12Memory),format=BGRA`) or `d3d11upload -> d3d11convert -> appsink` (`video/x-raw(memory:D3D11Memory),format=BGRA`), falling back to `NV12` / `RGBA` caps (`videoconvert -> appsink`) when zero-copy links fail or hardware decoding is disabled. Borrowed NT handles are extracted and synchronized in `src/video_player/d3d12.rs` / `d3d11.rs`, imported into `wgpu` via `OpenSharedHandle` (`src/wgpu_shaders/d3d_video.rs`); `NV12` frames render through `src/wgpu_shaders/nv12_video.rs`; CPU consumers and fixed-dimension thumbnails use `RGBA`. The `deinterlace` element playbin inserts is configured from `element-setup` (`configure_deinterlace_element`): `mode=auto`, `method=yadif`, `fields=top`. The appsink runs `qos(false)` so a skimming preview clock cannot drop frames.
_Avoid_: Video decoder pipeline, video copy path
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/player_init.rs`, `src/wgpu_shaders/d3d_video.rs`.

**`VideoSurfaceKey` / `GpuVideoSurfaceKind`**:
`VideoSurfaceKey` (`src/wgpu_shaders/mod.rs:14-21`) has **5 variants** — `Solo`, `SoloUpgrade`, `Manga(usize)`, `Stash`, `Transition` — each owning one persistent GPU surface. `GpuVideoSurfaceKind::{Nv12, D3d}` (`:25-28`) is what the draw path asks for to pick the painter. `upload_gpu_video_frame` (`:38-72`) keeps kinds mutually exclusive: importing a D3D surface removes the NV12 surface for that key and vice versa, and RGBA frames remove both. `SoloUpgrade` is a surface key, not a mode: it is the full-resolution solo upgrade player warming offscreen for a Masonry/Gallery tile-to-solo swap.
_Avoid_: Video texture, surface slot
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/mod.rs`.

**`VideoState`**:
The shared stream state the bus and appsink callbacks write into (`src/video_player/state.rs`): an adaptive frame queue (4, max 6) and a 16-buffer pool, stale frames dropped when a fresher one is available, limited-range (16-235) RGBA detected heuristically and expanded in place (`src/video_player/limited_range.rs`, SIMD over 8 channels). Local files enable playbin buffering with bounded rings: `LOCAL_FILE_BUFFER_DURATION_NS = 10 s`, `LOCAL_FILE_BUFFER_SIZE_BYTES = 50 MiB`, `LOCAL_FILE_RING_BUFFER_MAX_SIZE_BYTES = 96 MiB` (`state.rs:194-198`). Also holds `pending_resume_after_seek` and the shared `seek_generation`.
_Avoid_: Frame buffer, decode queue
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/state.rs`, `src/video_player/player_frames.rs`.

**Decoder Rank Policy**:
`src/video_player/decoders.rs`, `demotions.rs`, `candidates.rs`, `caps.rs`. Ranks go through `GST_PLUGIN_FEATURE_RANK`: D3D12 first, D3D11 next, the D3D12 AV1 decoder deliberately below D3D11 AV1 (it has hung pipelines on some NVIDIA drivers). Ranks are applied before any `gst::init` and re-applied on live features afterwards because probe workers may initialize GStreamer first. Software `avdec_*` decoders stay at `MARGINAL` (64) instead of `NONE`, so hardware (1024/512) still wins every autoplug while a `force-sw-decoders` pipeline (every first-frame extraction) can still pick `avdec_h265`. MPEG-2 is the exception: `avdec_mpeg2video` is ranked 2048 in every mode because hardware MPEG-2 decoders output blocky combing and strip `INTERLACED|TFF` flags `deinterlace` needs; hardware MPEG-2 keeps lower positive ranks as fallback. Hardware tiers demote `d3d12 -> d3d11 -> software` with a 60 s cooldown before reinstatement. `caps.rs` probes D3D12 availability at runtime.
_Avoid_: Codec priority list, prefer flags
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/decoders.rs`, `src/video_player/demotions.rs`.

**`HARDWARE_DECODE_MAX_SIDE` (hardware gate)**:
`HARDWARE_DECODE_MAX_SIDE = 4096` (`src/video_player/create.rs:111`): a stream larger than 4096 px on a side never reaches a hardware decoder (`demote_hardware_decoders_for_load`). `d3d12h264dec` accepts a 4096x6216 level-6 H.264 stream and delivers nothing; the attempt itself can fault the NVIDIA driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR`, `VK_ERROR_DEVICE_LOST`), and the removal is adapter-wide so it takes the viewer's device down. The gate runs before the first pipeline is built, is scoped per load by `RestoreDecoderRanks`, and leaves every source at or below 4096 (4096x2160 included) on hardware. Separately, the native-resolution GPU bound for Solo, Long Strip and Stash previews is `MAX_VIDEO_GPU_SIDE = 4096` (`src/app/decode.rs:88`): anything larger is scaled down for the GPU (the same file decodes at 2698x4096 through CPU convert/scale).
_Avoid_: Big video block, 4K gate
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/create.rs`, `src/app/decode.rs`.

**Silent Decoder Detection**:
`src/video_player/create.rs`: a decoder that accepts a stream but never fills the appsink is treated as a failure and demoted. When a playing pipeline delivers no frame within its first-frame grace period — `HARDWARE_FIRST_FRAME_TIMEOUT = 600 ms` (`:29`) for hardware, `SOFTWARE_FIRST_FRAME_TIMEOUT = 1500 ms` (`:30`), chosen at `:215-217` — every autoplugged decoder is demoted and the load retried: hardware demotion forces the codec's software fallback ahead of the remaining hardware tier, and a silent software decoder is demoted in favour of the next installed software decoder (`demote_silent_software_decoder`, `src/video_player/demotions.rs`). The chain walks D3D12 → D3D11 → software and openh264dec → avdec_h264. Rank changes a load makes are undone as soon as its pipeline exists (`reinstate_demotions_since`), so one silent file does not move the whole codec onto software for the cooldown. Silent decoders are remembered for ten minutes (`SILENT_DECODERS`, `:127`; `SILENT_DECODER_MEMO_TTL = 600 s`, `:102`). `MAX_DECODER_ATTEMPTS = 8` (`:125`) caps retries, and only a retry that retires a decoder this load has not tried counts as progress (openh264dec ↔ avdec_h264 would otherwise re-rank each other forever).
_Avoid_: Decoder blacklist, failed codec
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/create.rs`, `src/video_player/demotions.rs`.

**Video Probe Gate**:
`src/manga_loader/probe_gate.rs`: first-frame extraction opens a real pipeline that seeks and prerolls, so permits are bounded between `MIN_CONCURRENT_VIDEO_PROBES = 2` and `MAX_CONCURRENT_VIDEO_PROBES = 8` (both compile-time constants, `probe_gate.rs:39-40`); condvar acquisition with `VIDEO_PROBE_ACQUIRE_TIMEOUT = 400 ms`; on timeout the worker degrades to cheap shell/fallback dimensions instead of parking; a per-index `VIDEO_PROBE_COOLDOWN = 5 s`; an RAII `VideoProbePermit` threaded from first-frame extraction into dimension probing with a thread-local depth so one tile cannot take two permits. Probe pipelines set `uridecodebin::force-sw-decoders` so a folder sweep never leaves hardware decoder devices/shared handles behind.
_Avoid_: Video semaphore, probe lock
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/probe_gate.rs`.

**Revive Window**:
A failed or timed-out video thumbnail does not burn retry budget: it parks the pump and opens a revive window (`src/manga_loader/revive.rs`) after `VIDEO_THUMBNAIL_REVIVE_BASE_DELAY = 1 s`, doubling via `delay_for_revives` toward a `VIDEO_THUMBNAIL_REVIVE_MAX_DELAY = 10 s` ceiling, with at most **2** revives (`VIDEO_THUMBNAIL_REVIVE_MAX = 2`, `src/manga_loader/states.rs:64-68`; `revive.rs:43,55,92,109` check `state.revives < VIDEO_THUMBNAIL_REVIVE_MAX`), so effective delays are 1 s then 2 s and the 10 s ceiling is currently unreachable. Only an open window schedules a wake-up; a refused window is not demand; a live decode is never revoked. Hover can accelerate a revive (`accelerate_video_thumbnail_revive`); the UI's parked wake-up polls at 250 ms while `MANGA_DEMAND_PUMP_INTERVAL = 100 ms` (`src/app/mod.rs:2028`) pumps demand. Once `is_retry_settled(index, is_video)` reports the ceiling the tile is marked unloadable: it stops spinning, stops respawning a hover player and paints the X.
_Avoid_: Retry limit, thumbnail cooldown, 4 revives
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/revive.rs`, `src/manga_loader/states.rs`.

**First-Frame Thumbnail Extraction**:
`extract_video_first_frame_thumbnail` (`src/app/video/first_frame.rs:50`) produces a tile's `FirstFrame`. Source order: (1) if the GStreamer runtime is unavailable, OS shell only (`:56-78`); (2) software GStreamer (`:110-130`, trace `gst_sw`) then optional alpha-opaque software retry (`:131-152`, `gst_sw_alpha_retry`); (3) OS shell thumbnailer (`:159-176`, `win_shell`); (4) hardware GStreamer last resort (`:178-190`, `gst_hw`/`failed`). So it is **software GStreamer -> OS shell -> hardware GStreamer**, not shell first. Waits: Paused `set_state` timeout 8 s (`:725`), Null 1 s (`:733,824`), initial frame wait 1500 ms (`:782`), seek-to-zero timeout 2 s (`:793`), post-seek wait 3000 ms (`:806`), fallback wait 2500 ms (`:818`); `extract_first_frame_attempt()` aborts immediately on bus `Error` or `AsyncDone`/`Eos` with no prerolled frame, and falls back to the pre-seek preroll frame if the seek fails. The lightweight dimension probe (`src/video_thumbnail.rs`) has a 1500 ms deadline (`:185`), 8 s Paused timeout (`:172`), 1 s Null (`:178,202`). The first-frame pipeline downscales before `videoconvert`, applies `videoflip` from container rotation before measuring, converts NV12 with the exact BT.601/BT.709/BT.2020 matrix (`src/app/video/first_frame.rs`), matches limited-range expansion, and does not force `colorimetry=sRGB`. A thumbnail returned below `requested_side` is recorded as full resolution.
_Avoid_: Video poster, cover frame, snapshot
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/video/first_frame.rs`, `src/video_thumbnail.rs`.

**Video Coded vs Displayed Size**:
A video has a **coded** size and a displayed size: coded `1080x1080` with a 9:16 pixel aspect ratio is a `1080x1920` portrait clip, and phone clips carry rotation in the container. Every path that learns dimensions — `probe_video_dimensions_with_gstreamer`, the Windows shell metadata (`System.Video.HorizontalAspectRatio`/`VerticalAspectRatio`/`Orientation`), the first-frame extractor and `VideoPlayer` (`process_video_sample`, `VideoFrame::display_dimensions`) — applies PAR and rotation, so masonry slots, thumbnail bitmaps and live playback agree; `draw_manga_item()` also fits a texture whose aspect ratio diverges from a transient slot rect instead of stretching it. Video tiles use source dimensions for layout bounds; downscaled output frame size never feeds back into layout.
_Avoid_: Video resolution, stretched size
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_thumbnail.rs`, `src/video_player/player_frames.rs`, `src/app/manga/draw_item.rs`.

**Decode-Through Seek**:
An accurate video seek is a PAUSED decode-through seek, not a plain flushing seek (`plan_control_seek` → `execute_decode_through_seek`, `src/video_player/player_seek.rs` / `gst_threads.rs`): pause, arm the downstream `SeekDecodeGate` on the sink-bin ghost pads, flush-seek to the preceding keyframe (or let the demuxer snap when the container has no index), drop pre-target video/audio buffers, rewrite the first segment so the target starts immediately, prime the target frame from the preroll callback, resume if playback was active. Audio-only files and pipelines without the gate keep the plain flushing seek. `pending_resume_after_seek` (`state.rs`) is the resume the seek owes playback; `seek_generation` (bumped on Seek/Restart/track switches/Drop) lets an in-flight seek abort and a drag burst coalesce onto its last target. Synchronous seeks go through `plan_sync_seek` and the same gate. Keyframe targets come from the container's own index when present: `load_seek_keyframes_ns` (`player_init.rs`) reads Matroska `Cues` (via a `SeekHead` hop) or MP4 `stss` sync samples once, `new_with_keyframes` reuses that index on decoder-fallback retry, and `preceding_keyframe_ns` picks the start. `seek_policy` = `adaptive` (default), `accurate`, or `keyframe`. A committed seek is served by `position()` (`player_seek.rs`) until a real query lands near the target or 2.5 s pass, so seekbar thumbs do not flash to zero while the pipeline flushes.
_Avoid_: Fast seek, scrub, flushing seek
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/player_seek.rs`, `src/video_player/player_init.rs`.

**Container Guard (ISO-BMFF)**:
`src/video_player/container_guard.rs::reject_pathological_container` runs before `player_init` builds anything: `qtdemux` walks nested ISO-BMFF boxes recursively on its streaming thread, so a file whose boxes nest thousands deep overflows the stack with `STATUS_STACK_OVERFLOW` (not catchable by a panic hook or bus error). The guard is an iterative walk bounded by `MAX_CONTAINER_DEPTH = 64` and `MAX_CONTAINER_BOXES = 200_000`; it only walks files whose first box is a known QuickTime/MP4 type (Matroska, AVI and Ogg pay one 8-byte read) and guards the dimension probe and thumbnail path as well as playback.
_Avoid_: Container validator, file sanity check
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/container_guard.rs`.

**Alpha Video**:
`src/video_player/alpha.rs`: VP8/VP9 WebM with alpha needs `vp8alphadecodebin` / `vp9alphadecodebin` and `alphacombine`. When that path errors before preroll, the file is retried with the alpha decodebin ranked `NONE` and remembered in a 64-entry memo (`alpha_opaque_memoized`). Config key `video_alpha_opaque_fallback` (live-apply, default true). `--probe-video` prints ranks, autoplugged path and recorded reason. Every video tile's first frame goes through the alpha-aware extractor, so an alpha WebM still produces a thumbnail.
_Avoid_: Transparency handling, alpha fix
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/alpha.rs`.

**Video Focus Policy**:
Videos show thumbnails until focus is warranted; only one tile plays at a time. Masonry autoplays the hovered tile only after `masonry_video_playback_block` (`src/app/manga/video_safety.rs`) clears it (lost device, tile already failed in this window, or texture cache over its VRAM budget blocks playback and paints an X card via `paint_tile_playback_blocked_glyph`); hover previews decode at the tile's on-screen size (`masonry_hover_video_output_bounds`), not the adapter maximum. Long Strip plays the focused video at source quality and does not restart on zoom; its visible previews keep a RAM-only resume map pruned by spatial visibility (`src/app/video/resume.rs`). A focused load prerolls **paused**, pulls and uploads its first frame, and defers `play_async()` to the next frame (`manga_video_pending_play_after_paint`). Masonry/Gallery repaint every 7 ms like Long Strip.
_Avoid_: Autoplay, video focus rules
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/manga/video_safety.rs`, `src/app/manga/video_focus.rs`, `src/app/manga/video_load.rs`.

**Video Handoff and Staged Solo Upgrade**:
Handoffs do not restart decoders. A Long Strip tile's live `VideoPlayer` moves into Solo and back (`prepare_solo_video_handoff_from_strip` at `src/app/video/resume.rs:161`, caller `src/app/app_loop.rs:506`; `capture_solo_video_player_for_strip_entry` at `resume.rs:197`, caller `src/app/manga/hit_test.rs:100`; `install_manga_video_player_for_path` at `resume.rs:219`) keeping position, mute, volume and play state (the first two were renamed from `..._from_longstrip`/`..._for_longstrip_entry`). Masonry/Gallery cannot hand a tile-scaled pipeline over, so the tile-scaled player stays up as **LQ** while a full-resolution **HQ** pipeline warms offscreen and the two swap picture and audio in a single frame (`start_async_video_load_for_upgrade`, `poll_staged_solo_video_upgrade` in `src/app/media/solo_load.rs`). The UI never seeks HQ: it stores the live LQ playhead once a frame into `SoloVideoUpgradeSync` (`src/app/state.rs`, lock-free atomics: position, play state, seek epoch, cancel flag); `prepare_deferred_solo_video_upgrade` (`src/app/workers.rs`) prerolls HQ paused, muted and `SOLO_UPGRADE_INITIAL_LEAD_SECS = 0.75` s ahead; `SoloUpgradePhase::WaitingForTrigger` starts HQ at `SOLO_UPGRADE_STARTUP_LEAD_SECS = 0.045` s remaining, `WarmingLive` swaps only when HQ's PTS/samples advanced, it sits within `SOLO_UPGRADE_MAX_DRIFT_SECS = 0.18` s of LQ and is not buffering, with a re-upload fallback and `rescale_zoom_for_video_dimension_upgrade`. A paused LQ swaps within `SOLO_UPGRADE_PAUSED_MATCH_SECS = 0.08` s; a lead running past end parks at loop start; a user seek bumps the epoch. Upgrades that cannot be installed are discarded (leaving Solo, navigating away, wedged/errored HQ, no live frame within `SOLO_UPGRADE_LIVE_START_TIMEOUT = 3.5` s, EOS on non-looping, or `SOLO_UPGRADE_MAX_RESEEKS = 3`); `suppress_buffering_pause_for` stops a seek-time `BUFFERING` from pausing a live pipeline. `RIV_DIAG` traces `solo-upgrade-staged`, `solo-upgrade-play`, `solo-upgrade-swap`, `solo-upgrade-worker`. A grid → Long Strip switch evicts tile-scaled players.
_Avoid_: HQ swap, video LOD, solo video upgrade bug
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/video/resume.rs`, `src/app/media/solo_load.rs`, `src/app/workers.rs`.

**Video Audio, Tracks and Transport**:
Audio/subtitle track popups live in `src/app/video/tracks.rs`; external subtitle discovery matches the video stem (`external_subtitle_options_for_video`). Transport/volume icons in `src/app/video/icons.rs`, controls in `controls.rs`, main seekbar in `seekbar.rs` / `seek_mode.rs`. Settings: `muted_by_default` (`true`/`false`/`remember`, default `remember`), `default_volume` (`remember`/`number`, default `remember`), `loop` (default true). Bindings: `video_play_pause` (`space`), `video_mute` (`m`). Playback toggles: `prefer_hardware_decode` (true), `disable_hardware_decode` (false), `videos_only_navigation` (true). Priority bindings (Video tab, `Binding` kind): `priority_previous_file_binding` (`pageup`), `priority_next_file_binding` (`pagedown`), `priority_play_pause_binding` (`space`). A track/sidecar switch is a cue-list swap on the control thread, never a pipeline write from the UI thread.
_Avoid_: Audio engine, volume slider
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/video/tracks.rs`, `src/video_player/player_tracks.rs`, `src/video_player/player_volume.rs`.

**Subtitle Overlay**:
Text subtitles never go through `playbin`. `src/video_player/subtitles.rs` is a pure-Rust engine (encoding detection, SRT/WebVTT/ASS parsing); `src/video_player/container_subtitles.rs` extracts embedded text tracks sparsely on a background thread from local **MKV, WebM, MP4, M4V and MOV** files (`["mkv", "webm", "mp4", "m4v", "mov"]`, `:29`), walking the container structure directly (EBML for MKV/WebM, boxes for MP4/M4V/MOV) and seeking over every payload that is not a subtitle block. Sidecars and embedded cues are in-memory cue lists on the same `stream_time` clock as the uploaded video frame; switching tracks or sidecars is a swap of parsed cues (no pipeline write, no flush seek). The egui overlay in `src/app/video/subtitle_overlay.rs` draws them. Appearance rows: `subtitle_font_family` (`default`/`sans_serif`/`clean_sans`/`wide_sans`/`serif`/`monospace`), `subtitle_font_size_percent` (100), `subtitle_text_color` (`255, 255, 255`), `subtitle_text_opacity` (100), `subtitle_bold`/`italic`/`underline` (false), `subtitle_text_edge` (`none`/`shadow`/`outline`), `subtitle_bg_color` (`0, 0, 0`), `subtitle_bg_opacity` (71), `subtitle_bottom_margin_percent` (3).
_Avoid_: Playbin subtitles, subtitle stream
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/subtitles.rs`, `src/video_player/container_subtitles.rs`, `src/app/video/subtitle_overlay.rs`.

**Exact ASS Rendering**:
ASS/SSA can be rendered *exactly* (styles, positioning, karaoke) by libass through GStreamer's `assrender`, behind the **Exact .ASS rendering** toggle `subtitle_exact_ass` (default true). This is a standalone micro-pipeline in `src/video_player/ass_renderer.rs` driven from the UI thread; the main playback pipeline is untouched (`PLAY_FLAG_TEXT` stays off, so zero-copy D3D12 output, clock sync and 0 ms switching keep working). A transparent RGBA `appsrc` feeds `assrender`, whose `text_sink` receives the script header as `codec_data` on the caps and one buffer per event; an `appsink` returns the composited frame. The canvas is the video size capped at 1920 px on the longer edge; embedded MKV font attachments are injected as `GST_TAG_ATTACHMENT` samples; a marker buffer queued behind the events (seen and dropped by a pad probe on `text_sink`) makes the two-`appsrc` handoff race-free. Nothing renders when no event covers the requested time, a repeated time is served from the frame cache, and a backward seek rebuilds the micro-pipeline. The EBML scanner reads `SeekHead` first and jumps to `Attachments` before clusters so fonts of a cue at `t = 0` are already registered. Every failure (plugin missing, bad header, timeout) is recorded and falls back to the egui overlay, never to a stalled video.
_Avoid_: Libass pipeline, subtitle renderer
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/ass_renderer.rs`.

**Missing GStreamer Runtime**:
When the GStreamer runtime is absent or fails to load, images still work and video shows the dedicated missing-GStreamer notice (reserved for that case; other failures show the real decode/playback text in the **Solo Media Error Card**). The first-frame extractor uses OS shell only when GStreamer is unavailable; `gstreamer_available` gates the video startup window's `start_visible`. `docs/troubleshooting.md` documents the 64-bit MSVC runtime requirement.
_Avoid_: No decoder, install prompt
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/video_player/env.rs`, `src/app/bootstrap.rs`, `src/app/ui/draw_image.rs`.

---

## 6. Spatial indexing, virtualization, LOD, and rendering/WGSL shaders

**Spatial Index (`src/manga_spatial.rs`)**:
`rstar::RTree` wrapper (`SpatialRect { index, min, max }`, `query_indices`, `query_vertical_band`) used for strip/masonry viewport virtualization. Overlap semantics match the linear scan exactly, results are sorted and deduplicated, and strip mode uses a very wide synthetic X range because visibility is Y-only. Built from the layout caches (§6.13) whenever bounds change; the linear path (`manga_collect_visible_indices_linear`) is used for small folders. Queries are counted as `MangaVisibleQueryRtree` / `MangaVisibleQueryLinear`.
_Avoid_: Spatial grid, viewport index
_See_: §7 "Visible-item queries" in `ARCHITECTURE.md`; `src/manga_spatial.rs`, `src/app/manga/spatial.rs`.

**Virtualization Backend**:
Config key `manga_virtualization_backend` (`src/config/types.rs:90-95::MangaVirtualizationBackend::{Auto, Linear, RTree}`, Settings tab Performance, default `rtree`). `linear` always scans, `rtree` always uses the `rstar::RTree`, `auto` switches to the R-tree at `MANGA_VIRTUALIZATION_AUTO_RTREE_MIN_ITEMS = 2048` (`src/app/mod.rs:1963`). Code: `src/app/manga/spatial.rs`.
_Avoid_: Visibility mode, index mode
_See_: §7 "Visible-item queries" in `ARCHITECTURE.md`; `src/app/manga/spatial.rs`, `src/app/mod.rs`.

**LOD Bucket**:
One value of `LOD_SIDE_BUCKETS` (`src/manga_loader/constants.rs:37-40`), **15 buckets**: `96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 2560, 3072, 4096, 5120, 6144`. Requested texture sides are rounded up to the next bucket, clamped to source size and `max_texture_side`; the loader tracks the highest side loaded per index to skip redundant work. Both strip/masonry (`src/app/manga/lod.rs`, `masonry_lod.rs`) and Solo (`src/app/solo/lod.rs`: `solo_quantize_target_texture_side_pure`, `solo_target_texture_side_for_display_max`, `solo_lod_candidate_sides`, `solo_pending_layout_display_min_side` at `:473`) use the same buckets. A bucket is **not** a thumbnail and not a mipmap level.
_Avoid_: Texture size, resolution tier
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/constants.rs`, `src/app/solo/lod.rs`.

**LOD Target Side and Policy Knobs**:
`ImageViewer` constants (`src/app/mod.rs`): `MANGA_DYNAMIC_TARGET_MIN_SIDE = 192` (`:1983`), `MANGA_DYNAMIC_TARGET_OVERSCAN = 1.35` (`:1985`), `MANGA_MASONRY_DYNAMIC_TARGET_DENSE_MIN_SIDE = 64` (`:1987`), `MANGA_MASONRY_DYNAMIC_TARGET_MIN_SIDE = 96` (`:1989`), `MANGA_TEXTURE_UPGRADE_MIN_DELTA_SIDE = 64` (`:1993`), `MANGA_TEXTURE_UPGRADE_MIN_RATIO = 1.12` (`:1995`), `MANGA_TEXTURE_UPGRADE_MASONRY_MIN_DELTA_SIDE = 96` (`:1997`), `MANGA_TEXTURE_UPGRADE_MASONRY_MIN_RATIO = 1.24` (`:1999`). The "target side" is the pixel long side requested from decoders for the current zoom/density; upgrade hysteresis stops tiles oscillating between sizes; the refine pass sharpens after settle (§6.9 of `ARCHITECTURE.md`).
_Avoid_: Zoom level, quality knob
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/mod.rs`, `src/app/manga/lod.rs`.

**`MangaLoader`**:
`src/manga_loader/loader.rs:36` — the background pipeline for Long Strip, Masonry **and** Gallery. Key modules: `loader.rs` (struct, channels, probes), `ctor.rs` (constructors, decode pool, `manga-dimension-worker`), `coordinator.rs` (coordinator thread loop), `decode.rs` (one tile decode), `demand.rs` / `demand_types.rs` (`Demand`, `ScreenView`, `DemandPlan`), `prefetch.rs` (window maths, `retarget_pending`), `take.rs` (drain into UI), `queries.rs`, `dim_base.rs`, `probe_dims.rs`, `states.rs`, `retry.rs`, `retry_visible.rs`, `backoff.rs`, `revive.rs`, `probe_gate.rs`, `tiling.rs`, `texture_cache.rs`, `cache_control.rs`, `budget.rs`, `limits.rs`, `constants.rs`, `trace.rs`, `types.rs`. Bounded topology: decode queue `WorkQueue` capped at `MAX_PENDING_REQUESTS = 512` (`limits.rs:63`), decoded result mailbox `MAX_PENDING_UPLOADS = 128` (`limits.rs:37`), dimension channels 64 each, dedicated decode pool `available_parallelism - 2` clamped 1-6 below-normal threads, dimension probes on their own OS thread, `defer_large_drop`'s `bg-large-dropper`, and the UI-side decoded mailbox (`MANGA_DECODED_MAILBOX_MAX_ITEMS = 64`, `..._MAX_BYTES = 512 MiB`, `src/app/mod.rs:1948,1952`, trimmed `src/app/manga/mailbox.rs:276-279`).
_Avoid_: Manga engine, strip pipeline, gallery loader
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/loader.rs`, `src/manga_loader/coordinator.rs`.

**`Demand` / `DemandPlan`**:
`MangaLoader::demand(&Demand)` is the single per-frame decision: the UI hands in visible indices, anchor, layout, LOD target side, filters and scroll direction (as `Demand`/`ScreenView`, `src/manga_loader/demand_types.rs:37,80`), and gets back a `DemandPlan` (`:178`: prefetch capacity hint, pinned set). `take.rs` drains decoded textures and dimension updates back on the UI thread; `queries.rs::demand_outstanding` answers "is the pump needed". There is no hand-sequenced preload range API.
_Avoid_: Preload request, load list
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/demand_types.rs`, `src/manga_loader/demand.rs`, `src/app/manga/demand.rs`.

**`WorkQueue` and Screen Priority**:
`src/work_queue.rs`: a shared, re-keyable, droppable priority queue ordered by `(priority, seq)` with coalesced wakes; the UI thread re-keys queued work every frame the visible set changes (`src/app/manga/demand.rs::manga_retarget_pending_loads` → `src/manga_loader/prefetch.rs::retarget_pending`). Priority bands (`limits.rs:44-59`): visible-repair `-200_000`, jump destination `-150_000`, on-screen `-100_000 + rank`, speculative `>= 0`; `rank` follows serve order (`manga_visible_serve_order` in `src/app/manga/spatial.rs:257`, visible tiles by on-screen top, reversed while scrolling down). Work outside the keep window plus `SCREEN_DROP_RADIUS_SCREENS = 2` viewports is dropped and its `loading_indices` mark cleared. `manga_navigation_active_for_heavy_work()` (`src/app/manga/visible_index.rs`) stands heavy work down while the viewport moves (scrollbar drag, autoscroll, wheel within `MANGA_WHEEL_NAV_GRACE_MS = 150 ms` (`src/app/mod.rs:2006`), pan, held zoom, unsettled scroll target `> 0.25 px`, seek drag, GIF scrub); `manga_settle_upgrade_wake()` returns how long the idle loop may sleep before the policy flips, including `manga_settle_debounce_remaining()`. Counters: `SQ queued/dropped/re-keyed` (`MangaLoader::screen_priority_stats` → `work_queue::QueueStats`).
_Avoid_: Priority channel, queue sort
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/work_queue.rs`, `src/app/manga/demand.rs`, `src/app/manga/visible_index.rs`.

**Masonry Quality Refinement and Scroll Settle**:
`MASONRY_QUALITY_REFINE_SETTLE_MS = MANGA_SETTLE_DEBOUNCE_MS = 600` (`src/app/mod.rs:2008-2012`), `..._MAX_FRAMES = 12`; the visible-only refine pass starts only once `manga_settle_debounce_remaining()` is `None` and no navigation, deferred mipmap work or metadata preload is in flight. The wheel spring (`manga_tick_wheel_scroll_animation`) and inertial lerp (`manga_tick_scroll_animation`) integrate in `f64` even though `manga_scroll_offset`, `manga_scroll_target` and `manga_scroll_velocity` are `f32` (`src/app/manga/scroll_input.rs`): at deep offsets (≥ 2^16 px) one `f32` ULP is coarser than `INTERIOR_SNAP_POSITION_EPSILON = 0.05`, so an `f32` spring would stall one ULP from its target forever and pin navigation LOD / refine. `manga_scroll_exact_offset: Option<f64>` carries the exact position and auto-resyncs from the `f32` field; boundary snapping keeps its `max_scroll*EPSILON*4` tolerance. A resident paused Solo player no longer takes the repaint slot in manga mode (`app_loop` honours `video_player.is_some()` only outside manga mode).
_Avoid_: Scroll fix, settle timer
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/scroll_input.rs`, `src/app/manga/masonry_lod.rs`, `src/app/manga/visible_index.rs`.

**Self-Healing Visible Tiles and Retry**:
`RetryRepair::{None, ForceReload, ResetState}` (`src/manga_loader/retry.rs`, `retry_visible.rs`, `src/app/manga/demand.rs`): plain retry, quality upgrade or stall heal; `ResetState` clears in-flight bookkeeping, but **both** retry paths preserve the per-index attempt count in `backoff.rs` (a retry that forgets failures is an infinite loop for a corrupt file). Retry backoff 250 ms → 4000 ms, at most 3 attempts. Stall heal `MANGA_PLACEHOLDER_STALL_RETRY_MS = 900 ms` (`src/app/mod.rs:2018`); texture miss heal after `MANGA_TEXTURE_MISS_HEAL_AFTER = 1500 ms`, max `MANGA_TEXTURE_HEAL_MAX = 3` per `MANGA_TEXTURE_HEAL_WINDOW = 30 s` (`:2031,2051,2053`); spinner after `MANGA_PLACEHOLDER_SPINNER_AFTER = 300 ms` (`:2034`, max 64 per frame `:2037`) on one continuous `manga_texture_missing_since` timer so a quality upgrade does not flash the spinner. `is_retry_settled(index, is_video)` at `VIDEO_THUMBNAIL_REVIVE_MAX` marks the tile unloadable (stops spinning, paints the X).
_Avoid_: Placeholder repair, retry loop
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/retry.rs`, `src/manga_loader/backoff.rs`.

**Tall-Page Tiling**:
`src/manga_loader/tiling.rs`: an 800x20000 webtoon page is decoded once at full width and cut into horizontal strips instead of being squeezed into `max_texture_side`. `should_tile_vertically(width, height, max_texture_side)` triggers when `height > max_texture_side`, or when `height > MANGA_TALL_TILE_MIN_HEIGHT = 4096` **and** `height >= 2 x width` (`MANGA_TALL_ASPECT_RATIO`, `tiling.rs:7,11,14`); `compute_tall_tiled_dimensions` caps only the width (`target_width_side.min(max_texture_side)`) then clamps total RGBA bytes; `slice_rgba_into_vertical_tiles` cuts strips of `MANGA_TILE_HEIGHT = 2048` px into `DecodedTile { y_start, height, color_image }` on the decode thread and `rgba_slice_to_color_image` builds each strip's `egui::ColorImage` there too. Upload/evict strips via `visible_tile_range` / `eviction_keep_tile_range` plus `MangaTextureCache::set_tiled_slot_gpu` / `evict_tiled_*`. A single decoded page never exceeds `MAX_UPLOAD_RGBA_BYTES = 256 MiB` as one payload; the CPU source kept for later strips counts in the cache's resident bytes.
_Avoid_: Webtoon slicing, image split
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/tiling.rs`, `src/manga_loader/texture_cache.rs`.

**`MangaTextureCache`**:
`src/manga_loader/texture_cache.rs`: a pinned visible set (`HashMap`, visible indices) plus an unpinned LRU — a plain LRU would evict on-screen tiles. Retention is a **byte budget** (`texture_cache_vram_limit_mb`, default **1024 MiB**, `src/config/defaults.rs:120`; `Int 64..8192`, applied via `set_max_bytes`, `texture_cache_budget_bytes` `budget.rs:46-48`): entries release least-recently-used and only when resident bytes (uploaded textures plus the CPU sources kept for tiled pages) exceed it. `MANGA_CACHE_MIN_ENTRIES = 64` / `MANGA_CACHE_MAX_ENTRIES = 1024` (`budget.rs:36,38`) are prefetch sizing hints only — there is no entry-count eviction ceiling. `MASONRY_CACHE_BUDGET_BYTES_IDLE = 768 MiB` / `..._NAV = 512 MiB` (`budget.rs:41,43`) clamp prefetch sizing (`prefetch.rs:152-154`). Resident bytes are a running total updated by every insert/remove/replacement/tiled-slot mutation so budget checks are O(1); tiled slots mutate only through `set_tiled_slot_gpu` and `evict_tiled_*`.
_Avoid_: Texture LRU, VRAM cache
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/manga_loader/texture_cache.rs`, `src/manga_loader/budget.rs`.

**Layout Caches**:
Long Strip: cumulative Y-offset vector (index → start/end) plus cached total height (`src/app/manga/layout_height.rs`, `layout_cache.rs`). Masonry: per-item absolute slot rectangles, aspect-fit display rect inside each slot, cached content height (`src/app/manga/masonry_layout.rs`). Both can build a `manga_spatial` index from those bounds; rebuilds are measured separately (`MasonryLayoutRebuildMs`, `MasonrySpatialRebuildMs`). The grid layout cache is keyed by layout kind (`masonry_layout_is_gallery`) so restoring Gallery with a cached Masonry layout (or the reverse) invalidates it; a video-resume traversal rebuilds when discovered dimensions changed or the restored kind differs. Video tiles use source dimensions for bounds.
_Avoid_: Layout store, rect cache
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/masonry_layout.rs`, `src/app/manga/layout_height.rs`, `src/app/masonry/dim_cache.rs`.

**GPU Upload Discipline and `manga_*` Budgets**:
Decoded payloads never touch a texture from a worker: results land in the UI mailbox, uploads are sorted visible / near-visible / far, the batch adapts (base 6, min 3, max 20: `MANGA_UPLOAD_BATCH_BASE/MIN/MAX`, `src/app/mod.rs:1942-1946`), soft budget `MANGA_UPLOAD_P95_SOFT_BUDGET_MS = 4.5`, hard `7.5` (`:1957,1959`), masonry navigation forces the minimum batch, and every upload goes through `texture_upload::upload`. Two per-frame budgets scale off `current_frame_budget_ms()`: a wall-clock budget (`manga_inline_upload_budget_ms`: 25% clamped 0.8-2 ms navigating, 45% clamped 1.8-6 ms idle) and an RGBA byte budget (`manga_upload_byte_budget`: 1 MiB/ms clamped 4-14 MiB navigating, 1.6 MiB/ms clamped 6-24 MiB idle). If the previous VSync-paced uploading frame ran past 1.35x the frame period, `manga_should_backoff_uploads` skips uploads for one cooldown frame. Code: `src/app/manga/mailbox.rs`, `process_loads.rs`, `video_textures.rs`, `upload.rs`.
_Avoid_: Upload throttle, batch cap
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/manga/process_loads.rs`, `src/app/manga/mailbox.rs`.

**`UploadKind` / `UploadPolicy` / `texture_upload.rs`**:
`src/texture_upload.rs` is the single home for GPU texture creation: `UploadKind` (`:79+`: `StaticImage`, `AnimatedFrame`, `VideoFrame`, `VideoThumbnail`, `MangaVideoThumbnail`, `StaticThumbnail`, `MangaPage`, `MangaAnimatedFrame`, `Placeholder(StaticImage|Video|AnimatedImage)`) → `KindRule { filter, gate, meaningful_minify, navigation_veto, frame_budget_veto }`. `UploadPolicy` (`:265-290`) and `wants_mipmap` (`:482-500`) decide mipmaps; `MAX_UPLOAD_RGBA_BYTES = 256 MiB` (`:18`) and `oversized_payload_reason` reject a payload before it can cost 2x in `color_image`. The RGBA → `egui::ColorImage` conversion lives here too (`rgba_slice_to_color_image`, `rgba_vec_to_color_image`) and is what workers call, so the UI thread only hands an `Arc<ColorImage>` to `upload`.
_Avoid_: Texture factory, image upload
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/texture_upload.rs`.

**Mipmap**:
The GPU mip chain in an egui/wgpu texture, controlled by `UploadPolicy` / `wants_mipmap` (`src/texture_upload.rs:265-290`, `:482-500`): built only when the texture beats its on-screen size by `MEANINGFUL_MINIFY_RATIO = 1.15` (`:11`), minified below the configured min side (`MIN_MIPMAP_SIDE_FLOOR = 1`, `:14`), and never for per-frame media. Settings: `manga_mipmap_static` (true), `manga_mipmap_video_thumbnails` (true), `manga_mipmap_min_side` (128 px, `Int 1..4096`). The scaling shader receives `has_mipmaps` (`ScalingUniforms.has_mipmaps`) and takes `ExtremeMinify` → trilinear fetch for minified mipmapped textures (`scaling_fast.wgsl:130-155`). A mipmap is not a thumbnail and not an LOD bucket.
_Avoid_: Texture pyramid, LOD chain
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/texture_upload.rs`, `src/settings_registry/table.rs`.

**WGSL Shaders and Render Pipelines**:
`src/wgpu_shaders/` holds **5 `.wgsl` files and 5 render pipelines** registered in the `callback_resources` of the egui renderer and drawn through `egui_wgpu::PaintCallback` on top of the normal egui pass: `scaling_fast.wgsl` → `riv_scaling_pipeline_fast` (`riv_scaling_shader_fast`), `scaling_lanczos3.wgsl` → `riv_scaling_pipeline_lanczos3`, `scaling_lanczos2.wgsl` → `riv_scaling_pipeline_lanczos2`, `nv12_video.wgsl` → `riv_nv12_video_pipeline` (`riv_nv12_video_shader`), `d3d_video.wgsl` → `riv_d3d_video_pipeline` (`riv_d3d_video_shader`). `src/wgpu_shaders/mod.rs` wires `register_video_shader_resources` (`:31-34`); `register_nv12_video_resources` (`nv12_video.rs:444`) and `register_d3d_video_resources` (`d3d_video.rs:527`) register the video pipelines, which still initialize lazily in their `prepare` paths (`nv12_video.rs:620-621`, `d3d_video.rs:740-741`). Each module has `@vertex vs_main` plus `@fragment fs_main_gamma`/`fs_main_linear` (chosen by target format). The old single scaling module is gone, split into `scaling_fast.wgsl`, `scaling_lanczos3.wgsl` and `scaling_lanczos2.wgsl`.
_Avoid_: Custom renderer, GPU shader suite
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/mod.rs`, `src/wgpu_shaders/scaling.rs`.

**Scaling Filter Mode and Pipeline Tier**:
Two enums in `src/wgpu_shaders/scaling.rs`: `ScalingFilterMode` (`:29-40`: `CatmullRom = 0`, `Lanczos3 = 1`, `ExtremeMinify = 2`, `Exact1To1 = 3`, `Nearest = 4`) chosen by `select_scaling_filter_mode` (`:181-227`) in this exact order — (1) `Nearest` if user `TextureFilter::Nearest`; (2) `Exact1To1` if tex dims 0 / dst dims ≤ 0, or `|src-dst| <= 0.5 px` on both axes after rotation swap; (3) `CatmullRom` if `minify_ratio <= 1.0`; (4) `ExtremeMinify` if `has_mipmaps && minify_ratio >= MIP_TRILINEAR_MIN_RATIO` (`1.0 / 0.90`, `:177`); (5) `CatmullRom` if unmipmapped and `dst_w * dst_h > LANCZOS3_MAX_DST_PIXELS` (`1_500_000.0`, `:174`) and `minify_ratio <= 4.0`; (6) `Lanczos3` if `minify_ratio <= 4.0`; (7) else `ExtremeMinify` (mipmapped trilinear, or Lanczos2 when unmipmapped). `ScalingPipelineTier` (`:57-98`: `Fast = 0`, `Lanczos3 = 1`, `Lanczos2 = 2`) `for_mode` (`:67-76`) maps `Lanczos3 → Lanczos3`, `ExtremeMinify if !has_mipmaps → Lanczos2`, everything else → `Fast`; `wgsl()` (`:83-96`) maps `Fast → None` (`SCALING_FAST_WGSL`) and heavy tiers to heavy modules. `ImageFilter` is the CPU resample setting (`downscale_filter` default `lanczos3`, `gif_resize_filter` default `triangle`); `TextureFilter` is the sampler setting (`texture_filter_static`/`_animated`/`_video`, default `linear`). Do not conflate the three.
_Avoid_: Shader mode, filter enum
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/scaling.rs`.

**`ScalingUniforms` and `paint_scaled_image`**:
`paint_scaled_image` (`src/wgpu_shaders/scaling.rs:1118`) replaces the "draw a texture into a rect" call for stills and thumbnails. `ScalingUniforms` (64 bytes; `UNIFORM_SIZE_BYTES = 64`, `INITIAL_UNIFORM_BUFFER_SLOTS = 64`, `:21-24`) carries the **sub-UV crop** (`compute_clipped_sub_uv`, shared with the video shaders) so a zoomed/panned image samples only its visible UV rect; rotation and flipping happen inside `apply_rotation_and_flip` in the shader (one draw call); uniform slots are pooled in a persistent buffer and bind groups cached in an `LruCache` with a stale-pass epoch (`DEFAULT_BIND_GROUP_CACHE_CAP = 128`, `BIND_GROUP_STALE_PASS_THRESHOLD = 16`). Labels: `riv_scaling_uniform_bgl` (`:336`), `riv_scaling_texture_bgl` (`:351`), `riv_scaling_pipeline_layout` (`:373`), `riv_scaling_linear_sampler` (`:422`), `riv_scaling_uniform_buffer` (`:587`), `riv_scaling_uniform_bind_group` (`:593`), `riv_scaling_texture_bind_group` (`:633`).
_Avoid_: Image quad, draw callback
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/scaling.rs`.

**Scaling Warm-Up and Readiness**:
Scaling shaders compile off the UI thread. `register_scaling_resources` (`scaling.rs:734`); `start_fast_scaling_warmup` (`:830`, thread `scaling-fast-warmup` at `:865`); `spawn_heavy_scaling_warmup` (`:895`, thread `scaling-heavy-warmup` at `:910`); readiness checks `fast_scaling_ready` (`:936`) and `heavy_scaling_ready` (`:942`). Called at startup from `src/app/decode.rs:260-285` with `predicted_startup_scaling_tier` (`src/app/startup_prewarm.rs:278`); `ScalingPaintCallback::prepare` (`scaling.rs:991-1045`) adopts the warm-up result or builds synchronously. The startup reveal waits on readiness in `src/app/ui/zoom.rs:91-160` (exact 1:1 skips the fast wait; heavy waits for heavy; 2 s budget).
_Avoid_: Shader precompile, pipeline cache
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/scaling.rs`, `src/app/decode.rs`.

**D3D Shared Handle Cache**:
`src/wgpu_shaders/d3d_video.rs`: imported GStreamer `D3D12Memory`/`D3D11Memory` NT handles are cached per surface up to `MAX_CACHED_HANDLES_PER_SURFACE = 16` (`:22`) and, because a cached handle pins the decoder-pool buffer it was opened from, also by bytes (`MAX_CACHED_HANDLE_BYTES = 192 * 1024 * 1024`, `:30`): sixteen handles are nothing at 1080p and 580 MiB at 4K. `INFLIGHT_SAMPLE_RING_LEN = 3` (`:31`) keeps a few samples alive so a texture is not released while the GPU may still read it. NV12 surfaces (`nv12_video.rs`) use persistent `R8Unorm` Y + `Rg8Unorm` UV planes with `Nv12Uniforms` carrying matrix (BT601/709/2020) and range (limited/full).
_Avoid_: Handle pool, texture cache
_See_: §11 "Rendering and GPU shaders" in `ARCHITECTURE.md`; `src/wgpu_shaders/d3d_video.rs`, `src/wgpu_shaders/nv12_video.rs`.

**`static-dxc` (reverted)**:
`7ec92ac` enabled `wgpu`'s `static-dxc` feature for faster DX12 shader compilation (adding `mach-dxcompiler-rs`/`lhash` and DXC licenses); `f3bbf95` reverted it. At HEAD `Cargo.toml` has `wgpu = "30.0"` with no features, and no `static-dxc`, `mach-dxcompiler-rs` or DXC license files remain. Do not re-land it without new evidence.
_Avoid_: DXC shader compiler, wgpu feature
_See_: §14 "Performance catalogue" in `ARCHITECTURE.md`; `Cargo.toml`.

---

## 7. Caching, memory budgets, and persistence

**Decoded RAM Cache (`decoded_image_cache`)**:
Solo's decoded-image cache: `decoded_image_cache: moka::sync::Cache<String, Arc<CachedDecodedImage>>` (`src/app/mod.rs:284`, built `:1418-1424`) keyed by `cache_key::key(path, KeyScope::TextureSide(side))`, weighted by `ImageFrame::memory_bytes() + 256`. Bounds: `DECODED_IMAGE_CACHE_MAX_BYTES = 768 MiB` (`src/app/cache_state.rs:8`, applied as `.max_capacity`) and `DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES = 256 MiB` (`:12`) — entries larger than 256 MiB are skipped (checks at `src/app/solo/textures.rs:383`, `src/app/workers.rs:568`; the 768 MiB value is pinned by `src/app/tests.rs:10338`). `CachedDecodedImage` (`cache_state.rs:34-41`): `stamp: FileStamp`, `first_frame: ImageFrame`, `original_width`, `original_height`, `stream_kind`. **GIFs are never served from it** (one cached frame breaks animation), a directly captured JPEG first frame is not inserted, and toggling any `metadata_*` setting invalidates it (`src/app/metadata.rs:31`).
_Avoid_: Image cache, decoded cache, 384 MiB
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/app/cache_state.rs`, `src/app/mod.rs`, `src/app/solo/textures.rs`.

**Solo GPU Texture Cache (`solo_image_texture_cache`)**:
Solo's small LRU of uploaded textures: `solo_image_texture_cache: HashMap<String, CachedSoloImageTexture>` plus `solo_image_texture_cache_order: VecDeque<String>` (`src/app/mod.rs:293-295`); `CachedSoloImageTexture { stamp, texture: egui::TextureHandle, width, height, mipmap_enabled }` (`src/app/cache_state.rs:43-49`), keyed by `cache_key` + side. Bounds: `SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES = 8` (`src/app/mod.rs:1975`) and `SOLO_IMAGE_TEXTURE_CACHE_BUDGET_BYTES = 768 MiB` (`:1979`, enforced `src/app/media/swap.rs:199-203`). A cached entry is rejected and evicted when its GPU handle size no longer matches the recorded dimensions (an in-place upload from another file), and LOD refresh is skipped while a retained placeholder supplies display dimensions.
_Avoid_: Texture cache, LRU of images
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/app/cache_state.rs`, `src/app/solo/textures.rs`, `src/app/media/swap.rs`.

**`metadata_cache.redb` (Persistent Dimension Metadata Cache)**:
The persistent redb cache in `src/metadata_cache/`, stored at `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb` with a temp fallback (`backend.rs:24,31`), one table `media_dimensions`. It stores **dimensions + file-type code + animated flag + probe flags only — no thumbnails** (thumbnail tables were removed). `SCHEMA_VERSION = 3` (`encode.rs:29`), `DIMENSION_RECORD_EPOCH = 2` (`encode.rs:23`). Budget: `metadata_cache_max_size_mb` (default **1024 MiB**, `Int 0..1048576`, **RESTART**; `METADATA_CACHE_DEFAULT_MAX_SIZE_BYTES = 1 GiB`, `constants.rs:41`), enforced as a write gate by `SizeLimitedFileBackend` and by the idle prune (`PRUNE_INTERVAL_SECS = 60` s, `constants.rs:26`) evicting the oldest-written records first (`cached_at_secs`; migrated rows have age 0). Writer thread `writer.rs`: queue cap 512 (`:28`), batch max 64 (`:30`); RAM mirror first (`cache.rs`), disk fallback; dimension-record reads are deferred to the writer thread, never on the UI path. Epoch trust: a video record below the current epoch describes the coded frame rather than the displayed one, so the lookup misses and the file is re-probed (image dimensions unaffected). `probe_flags` trust: a lookup only trusts a record whose flags satisfy its own `MetadataOptions`; dimension probes use `for_dimension_probe` so ICC is never parsed just to size a tile. Older shapes migrate in place on open (pre-schema 5-field row, schema-2 13-field row decode with zero stamp/age); only a pre-split database (legacy thumbnail tables) or redb corruption rebuilds the file. Shutdown handshake `request_metadata_cache_shutdown()` pokes the writer and waits for `CACHE_WRITE_ACTIVE` to drain (`shutdown.rs`, `flags.rs`, `test_hooks.rs`).
_Avoid_: Thumbnail cache, media database, metadata store
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/metadata_cache/mod.rs`, `src/metadata_cache/encode.rs`, `src/metadata_cache/writer.rs`.

**Metadata Cache RAM Mirror**:
The in-memory mirror of `metadata_cache.redb` (`src/metadata_cache/cache.rs`), bounded by `DIMENSION_MIRROR_MAX_ENTRIES = 16_384` (`constants.rs:24`). Lookups hit the mirror first and fall back to redb; a miss is cheap and a write is applied to the mirror immediately, then queued for the writer. Eviction is free; the mirror is not the same thing as the image-metadata `SUMMARY_CACHE`.
_Avoid_: Metadata lookup map
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/metadata_cache/cache.rs`, `src/metadata_cache/constants.rs`.

**`folder_travel_cache.redb` (Folder Travel Positions)**:
Persistent scroll positions per folder + layout in `src/folder_travel_cache.rs`: redb file `folder_travel_cache.redb` (`:18`), table `folder_travel_positions` (`:14-15`), `FolderTravelLayoutMode::{LongStrip, Masonry}` (`:24-35`, key suffixes `"long_strip"` / `"masonry"`; Gallery travel state is stored under `Masonry` because `MangaLayoutMode::travel_layout()` collapses grids), key `cache_key::key(dir, KeyScope::TravelLayout(layout))` (`:185-193`). Defaults: max 64 MiB (`:21`), write queue 256 (`:22`), RAM mirror max 256 (`:23`), schema v1 (`:19`). This is persisted **scroll position**, not folder navigation history (in-RAM back/forward stacks, 256 entries) and not file-mutation undo.
_Avoid_: Scroll cache, reading position
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/folder_travel_cache.rs`.

**`cache_key` / `KeyScope`**:
`src/cache_key.rs`: one function, `key(path, KeyScope)`, and one spelling of cache identity across RAM, GPU and redb tiers. `KeyScope::{Bare, TextureSide(u32), TravelLayout(&'static str)}` (`:19-27`): `Bare` is byte-identical to redb keys (no suffix); `TextureSide(side)` appends `#ts{side}` for RAM/GPU texture caches; `TravelLayout(layout)` appends `#{layout}` for travel state. Absolute paths are kept, relative ones canonicalized, Windows case folded, empty rejected; `file_identity` (`:14-18`) supplies the size+mtime stamp the caches validate against.
_Avoid_: Cache id, hash key
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/cache_key.rs`.

**Image Metadata Summary Cache (`SUMMARY_CACHE`)**:
`src/image_metadata/cache.rs`: an in-memory LRU (`SUMMARY_CACHE`, `METADATA_SUMMARY_CACHE_ENTRIES = 128`, `:14`) keyed by path + file identity + options mask, serving View Metadata / `probe_metadata_cached` (`:35+`). Separate from `metadata_cache.redb`: this holds parsed `ImageMetadataSummary` values, not dimensions, and a Settings toggle changes the options mask so the next probe is fresh.
_Avoid_: Metadata cache, EXIF cache
_See_: §9 "Image and animation architecture" in `ARCHITECTURE.md`; `src/image_metadata/cache.rs`.

**RAM Thumbnails**:
Thumbnails are never written to disk. Folder placeholder card previews and modal/document thumbnails are RAM-only textures/bitmaps (`src/app/dialogs/thumbnails.rs`, `modal_thumbnail_cache` in `src/app/state.rs`, `src/app/folder/browse.rs` card jobs in `src/app/workers.rs`), regenerated from the source file on demand; `metadata_cache.redb` stores no thumbnails at all, and the three other "thumbnail" mechanisms (EXIF IFD1 preview, video `FirstFrame`, `UploadKind::*Thumbnail`) are decode-time payloads. `show_loading_spinners` gates the placeholder spinner.
_Avoid_: Thumbnail cache, metadata thumbnails
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/app/dialogs/thumbnails.rs`, `src/app/folder/browse.rs`, `src/app/workers.rs`.

**Masonry Folder Metadata Snapshots**:
Authoritative dimension bookkeeping and folder metadata snapshots in `src/app/masonry/dim_cache.rs` (`persist_current_masonry_folder_metadata_snapshot` `:70`, `restore_masonry_folder_metadata_snapshot` `:112`, `capture_masonry_mode_session_snapshot` `:174`), bounded by `masonry_metadata_ram_cache_limit_mb` (default **2048 MiB**, `src/config/defaults.rs:119`), converted by `masonry_metadata_ram_cache_limit_bytes` (`src/app/core_state.rs:18-22`) and applied at `dim_cache.rs:72,114`. `activate_masonry_authoritative_dimension_lock()` refuses to lock while `has_fallback_dimensions()` is true, so a folder snapshot is never persisted from invented/fallback geometry; warm-up pauses when leaving masonry and resumes when the list signature is unchanged. Separate from `metadata_cache.redb` and from image metadata.
_Avoid_: Folder metadata cache, dims store
_See_: §6 "Multi-item fullscreen: Long Strip and Masonry" in `ARCHITECTURE.md`; `src/app/masonry/dim_cache.rs`, `src/app/core_state.rs`.

**Memory Budgets at a Glance**:
Solo decoded RAM cache **768 MiB** weighted, skip entries > **256 MiB** (`cache_state.rs:8,12`); Solo GPU texture cache 8 entries / **768 MiB** (`mod.rs:1975,1979`); Strip/Masonry texture cache byte budget `texture_cache_vram_limit_mb` **1024 MiB** default, 64..8192 (`defaults.rs:120`); manga decoded mailbox 64 items / **512 MiB** (`mod.rs:1948,1952`); decode allocation floor 256 MiB, scratch 128 MiB / 64 MiB (`budget.rs:65,58,62`); large-decode permits 1..2 and 20 s wait (`large_decode.rs`); available-RAM guard 0.5 with 384 MiB floor (`memory_budget.rs:45,49`); GIF full-decode budget 1 GiB, window 72 (`constants.rs:61,54`); `MAX_UPLOAD_RGBA_BYTES` 256 MiB (`texture_upload.rs:18`); `metadata_cache_max_size_mb` 1024 MiB (RESTART), RAM mirror 16,384; `masonry_metadata_ram_cache_limit_mb` 2048 MiB; folder travel cache 64 MiB / 256 mirror / 256 queue; image-metadata `SUMMARY_CACHE` 128; D3D handle cache 16 handles / 192 MiB per surface; undo history 64 entries. Every budget is bounded; do not add an unbounded cache to the UI thread.
_Avoid_: Memory limits, cache sizes
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/app/cache_state.rs`, `src/manga_loader/budget.rs`, `src/image_loader/budget.rs`.

**Persistence Directories**:
`src/app_dirs.rs` (via `directories::BaseDirs`): config dir `%APPDATA%\rust-image-viewer` (`APP_DIR_NAME = "rust-image-viewer"`, `:6`, `:20-29`) holds `presets/<name>.ini`, `state.ini`, `stash.tsv`; local data `%LOCALAPPDATA%\rust-image-viewer` (`:31-39`) holds `metadata_cache.redb` and `folder_travel_cache.redb`; `%TEMP%\rust-image-viewer\` holds `panic.log`, `device-loss.log` and the downloaded `rust-image-viewer-setup.exe`; beside the executable live `env.local` and the `<exe>/.tmp/fs-trace/state.log` / `<exe>/.tmp/zoom-trace/state.log` traces. A `cargo test` build resolves the config directory to a per-process temp sandbox so tests never read or rewrite the live profile.
_Avoid_: AppData paths, config folder
_See_: §8 "Cache hierarchy" in `ARCHITECTURE.md`; `src/app_dirs.rs`, `src/config/paths.rs`.

**Config Write Rules**:
`Config::save` writes the **active preset** (never a built-in) and refreshes `state.ini` (`src/config/io.rs:396-405`); `[State]` is never stored in preset files. Live config is `%APPDATA%\rust-image-viewer\presets\<name>.ini`; `state.ini` carries runtime-only `[State]` (`active_preset`, `muted_state`, `volume_state`, `show_breadcrumb_bar`, `last_update_check_unix`); `assets/config.ini` is a legacy migration template only. `Config::load` resolves the remembered `active_preset` or first user preset, else creates `user.ini` (`io.rs:75-129`); a migrated preset is rewritten in place, never a built-in.
_Avoid_: Settings file, ini writer
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/io.rs`, `src/settings_registry/presets.rs`.

---

## 8. Configuration, presets, shortcuts, and legacy migration

**Preset (`presets/<name>.ini`)**:
Live configuration is a preset file in `<config dir>/presets/<name>.ini` (`presets_dir()` in `src/settings_registry/presets.rs:470-482`), where `<config dir>` is `%APPDATA%\rust-image-viewer` (`src/app_dirs.rs:20-29`). A preset file is plain `key=value` lines; `render_preset` (`presets.rs:61`) writes the canonical sections `["Settings", "Image", "Video", "Performance", "Shortcuts"]` (`:19`) for readability, but `parse_preset_detailed` (`:157`) **ignores every `[section]` line** (`:168`) — keys are global and resolved through `resolve_preset_key`, regardless of which section they appear under. Unknown keys produce the warning `unknown key \`{key}\` ignored`; duplicate keys are ignored; an explicit canonical key beats a deprecated alias unless the canonical is default and the alias customized. `rewrite_preset` (`:253`) regenerates a preset from the parsed values. Presets are user presets except the built-in `default`; `presets/legacy.ini`, `legacy-2.ini`, … are created by the legacy import when `user.ini` or `state.ini` already exists.
_Avoid_: Config file, settings.ini
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/presets.rs`, `src/config/io.rs`.

**Built-in `default.ini`**:
The one built-in preset: `BUILTIN_PRESETS` contains only `default` (`src/settings_registry/presets.rs:695-697`), embedded from `assets/presets/default.ini`. It is **read-only and regenerated**: `ensure_builtin_presets_in` (`:494-503`) overwrites it from the embedded template; `is_builtin(name)` is true iff the trimmed name is `"default"` (`:505-507`). `assets/presets/default.ini` must stay **byte-identical** to `render_preset("default", true, capture(&Config::default()))` — enforced by `default_asset_is_byte_identical_to_render` in `src/settings_registry/tests.rs`. Never hand-edit it; never write `Config::save` output into it.
_Avoid_: Default config, template preset
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `assets/presets/default.ini`, `src/settings_registry/tests.rs`, `src/settings_registry/presets.rs`.

**`user.ini` (default user preset)**:
`USER_PRESET_NAME = "user"` (`src/config/paths.rs:24`). `ensure_user_preset_in` (`presets.rs:600-611`) creates `presets/user.ini` as a copy of the default when absent. `Config::load` / `load_from_dirs` (`src/config/io.rs:75-129`) resolves the remembered `active_preset` from `state.ini`, else the first user preset, else creates `user.ini` (`resolve_active_preset_in_dir` `:132-145`); `Config::save` writes the active preset (never a built-in) and refreshes `state.ini` (`io.rs:396-405`). User preset names are sanitized (`sanitize_preset_name`, reserved names, rename/delete/reset). `Config` has **131 persisted fields** (`src/config/config_struct.rs:15`).
_Avoid_: Main preset, active config
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/io.rs`, `src/settings_registry/presets.rs`, `src/config/paths.rs`.

**`state.ini`**:
Non-preset runtime state beside the presets: `STATE_FILE_NAME = "state.ini"` (`src/config/paths.rs:19`; `Config::state_path()` `src/config/io.rs:47`), written under `[State]` by the `StateFile` struct (`src/config/state_file.rs:10-18`; parser `io.rs:286-324`, writer `io.rs:346-378`): `active_preset`, `muted_state`, `volume_state`, `show_breadcrumb_bar`, `last_update_check_unix`. `[State]` is **never** stored in a preset file; `assets/presets/default.ini:5` documents that. Also holds the update-check stamp read into `Config.state_last_update_check_unix` (`src/config/config_struct.rs:172`).
_Avoid_: Session file, runtime config
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/state_file.rs`, `src/config/io.rs`.

**Legacy `config.ini` and Migration**:
`config.ini` is **not** live config; `assets/config.ini` (775 lines) is a legacy format/migration reference. `Config::migrate_legacy_config_in_dirs` (`src/config/io.rs:183-284`) looks for `config.ini`, `rust-image-viewer-config.ini` and `setting.ini` (`CONFIG_FILE_NAME`, `LEGACY_CONFIG_FILE_NAME`, `LEGACY_SETTINGS_FILE_NAME`, `src/config/paths.rs:17-26`; `find_legacy_config_in_dir` `io.rs:147-159`) in the config dir first and the exe dir only if no `presets/user.ini` and no `state.ini` exist; parses through the legacy alias table (`INI_ALIASES`), writes `presets/user.ini` if both it and `state.ini` are absent, otherwise a non-clobbering `presets/legacy.ini`, `legacy-2.ini`, … (`next_non_clobbering_legacy_preset_name` `io.rs:161-175`), migrates state fields if `state.ini` is absent, then best-effort removes the legacy file (`:281-283`).
_Avoid_: Old config, config template
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/io.rs`, `assets/config.ini`.

**`INI_ALIASES` and `parse_ini` (legacy reader)**:
The legacy reader `Config::parse_ini` (`src/config/parse_ini.rs`) uses section identities (`IniSection::{Settings, Image, Video, Performance, Shortcuts, State, Other}`, `src/config/ini_sections.rs`; `"quality"`/`"performance"`/`"image_quality"`/`"filters"` map to Performance, `"state"`/`"video_state"` to State). `alias_target(section, &key)` looks a key up in `INI_ALIASES` (`src/config/ini_aliases.rs`), whose rows carry the section, accepted alias spellings and the canonical setting key; only aliases listed for that section are accepted. If an alias resolves to a registry key it goes through the same `parse_value`/`set_without_cross_guards` path as preset files; keys without an alias are handled by section-specific legacy branches (for example `[Shortcuts]` `select_file`, `strip_item_open`, `strip_item_open_binding`, `manga_item_open_binding` → both `MangaGotoFile` and `MasonryGotoFile`, and `mark_file`). A setting that should also work from a legacy `config.ini` needs an `INI_ALIASES` row; otherwise it is silently ignored there. Contrast: the preset parser ignores section headers entirely.
_Avoid_: Section map, legacy key table
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/parse_ini.rs`, `src/config/ini_aliases.rs`, `src/config/ini_sections.rs`.

**`SETTINGS` Registry Table**:
`src/settings_registry/table.rs`: `SETTINGS` — **201 entries** (including **84** `Shortcuts` rows), each `Setting { id, key, tab, label, group, help, kind, applies, unused, action }`. `id` equals the table index (a new entry renumbers the tail, so `api.rs` ids must move with it); `unused` is false for all entries today; `action: Some(...)` on action rows. Tabs (`SettingsTab`, counts): General 6, Appearance 9, ZoomScroll 16, Motion 7, Autoscroll 12, Window 11, Files 3, Image 8, Video 23, Performance 22, Shortcuts 84. `group` is the card a row is drawn under (e.g. Performance holds `Hardware`, `Decode limits`, `Image scaling`, `Caches`, `Animation`; Appearance holds `Theme`, `Masonry`, `Colors`, `Overlays`, `Play button`). Kinds: `Bool` 37, `Float` 35, `Int` 21, `Enum` 16, `Rgb` 5, `Key` 3, `Modifier` 3, `Binding` 3, `BindingList` 78. `api.rs` exposes `get`, `get_num`, `set`, `set_num`, `capture`, `apply_values`, `setting_index_for_key`, `settings_search_results`, `app_consequence`; `accessors.rs` has generic `value_of` / `set_bool` / `set_num_field` / `set_text` over `Config`; `guards.rs` holds RGB text and muted/volume text parsing guards.
_Avoid_: Options table, config schema
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/table.rs`, `src/settings_registry/types.rs`, `src/settings_registry/api.rs`.

**`slider_only` and `hard_min`**:
`SettingKind::Int { min, max, slider_only, hard_min }` (`src/settings_registry/types.rs`). A bound that exists only to make the slider usable (`slider_only: true`) clamps the slider and **nothing else** — a number typed into the box or written into a preset file is honoured as it stands, down to `hard_min`. Examples: `max_decode_megapixels` (`min 8, max 1024, slider_only true, hard_min 1`, default 256 — a typed `10000` really is a 10000 MP limit, with `ABSOLUTE_MAX_DECODED_PIXELS = 1,000,000 MP` as the backstop) and `large_decode_threshold_megapixels` (`8..256, slider_only true, hard_min 1`, default 16). Non-slider-only ints (`parallel_large_decodes` 1..2, `metadata_cache_max_size_mb` 0..1048576, `texture_cache_vram_limit_mb` 64..8192, `masonry_metadata_ram_cache_limit_mb` 1..1048576, etc.) clamp to their stated range.
_Avoid_: Slider limit, typed clamp
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/types.rs`, `src/image_loader/budget.rs`.

**`Applies::Restart` (RESTART keys)**:
`Applies::{Live, Restart}` (`src/settings_registry/types.rs:36-39`). Exactly **four** entries are `Applies::Restart`: `startup_window_mode` (id 34), `single_instance` (id 35), `vsync` (id 37) and `metadata_cache_max_size_mb` (id 44). Everything else is `Applies::Live`. In this glossary and in `ARCHITECTURE.md`, `RESTART` means these four.
_Avoid_: Needs restart, static setting
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/table.rs`.

**`AppConsequence` (live apply)**:
`src/settings_registry/types.rs::AppConsequence` is the live-apply hook: `apply_values` reports which settings need the app to do something beyond writing `Config` — `FullscreenMode`, `MasonryItemsPerRow`, `MasonryItemsPerRowMax`, `AlphaOpaqueFallback`, `DecodeMegapixels`, `ParallelLargeDecodes`, `LargeDecodeThreshold`, `DecodeMemoryGuard`, `TextureCacheBudget`, `Theme`, `SubtitleFont`, `InvalidateMetadata`. Decode limits flow into atomics in `src/image_loader/budget.rs`, `large_decode.rs`, `memory_budget.rs` because decoders run on threads without `&Config`; `texture_cache_vram_limit_mb` applies through `MangaTextureCache::set_max_bytes`; `theme` applies through `ctx.set_theme` plus `windows_env::set_window_dark_titlebar`; a `metadata_*` toggle invalidates metadata/texture/layout caches.
_Avoid_: Side effects, apply callbacks
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/types.rs`, `src/settings_registry/api.rs`.

**Shortcuts (84 rows)**:
The Shortcuts tab has **84** rows in `SETTINGS`: 78 `BindingList` rows (`toggle_fullscreen`, `exit`, `pan`, `zoom_in`, all layout sets, Stash navigation, marked-file actions, video play/pause, etc.), **3 `Key` rows** (`mark_file`, `manga_mark_file`, `masonry_mark_file`; default `space`) and **3 `Modifier` rows** (`toggle_mark_file`, `manga_toggle_mark_file`, `masonry_toggle_mark_file`; default `ctrl`). Each action row carries `action: Some(Action::…)` and is stored as a binding-list string (e.g. `toggle_fullscreen` default `f, f11, f12, enter`; `next_image` default `arrowright, pagedown, mouse5`; `select_area`/`goto_file` default `mouse_right`). Layout tabs in the settings mirror the `manga_*` (Long Strip) and `masonry_*` (Masonry/Gallery) sets; the `Video` tab's `priority_*_binding` rows are `Binding`-kind priority bindings. Panning is split on the same rows: drag actions (`pan`, `manga_pan`, `masonry_pan`) keep only mouse-drag panning, while per-direction actions (`pan_up`/`pan_down`/`pan_left`/`pan_right` and manga/masonry equivalents) hold their wheel and key bindings.
_Avoid_: Hotkey list, key map
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/table.rs`, `src/config/actions.rs`.

**`InputBinding` / binding text**:
`src/config/bindings.rs` defines `InputBinding`: held modifiers plus a key, a mouse button with a click count, or a wheel axis. Tokens such as `ctrl+shift+a`, `shift+mouse_middle_triple`, `ctrl+scroll_left` and `ctrl+shift+alt+scroll_up` parse, match and round-trip through the preset file alike (`src/config/binding_text.rs`). Plain/Ctrl/Shift wheel tokens keep dedicated variants; every other combination is `ScrollWithModifiers(ScrollDirection, ShortcutModifier)`. Key parsing lives in `src/config/keys.rs`; `optional_binding_to_string`, `optional_mark_key_to_string`, `optional_shortcut_modifier_to_string` render the Key/Modifier rows. `wheel_steps_from_input` (`src/app/input/shortcuts.rs`) normalizes both wheel axes (`scroll_vertical_power`/`scroll_horizontal_power` default 1, `scroll_*_max_steps_per_event` 6, `scroll_*_points_per_tick` 50, `invert_vertical_scroll`/`invert_horizontal_scroll` false) and splits every event into all eight ctrl/shift/alt buckets per axis (`WheelSteps::y_for`/`x_for`); `scroll_left`/`scroll_right` behave exactly like up/down; discrete actions fire once per physical detent.
_Avoid_: Key token, shortcut string
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/bindings.rs`, `src/app/input/shortcuts.rs`.

**Deprecated `gallery_*` keys**:
Legacy `gallery_*` strings are read/rewritten as aliases for the canonical `masonry_*` entries: `deprecated_gallery_alias` (`src/settings_registry/presets.rs:22-45`) maps `gallery_pan` → `masonry_pan`, `gallery_goto_file` → `masonry_goto_file`, `gallery_freehand_autoscroll` → `masonry_freehand_autoscroll`, `gallery_mark_file` → `masonry_mark_file`, `gallery_toggle_mark_file` → `masonry_toggle_mark_file`, `gallery_pan_*` → `masonry_pan_*`; `src/config/actions.rs` also parses `gallery_pan`/`gallery_goto_file`/`gallery_go_to_file` spellings. They do **not** mean "the Gallery layout only" — they are the pre-Gallery naming for whatever is now the shared Masonry/Gallery actions. Unknown keys are ignored with a warning by the preset parser.
_Avoid_: Gallery bindings, old masonry keys
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/presets.rs`, `src/config/actions.rs`.

**`Action` and unexposed `Minimize`/`Close`**:
`src/config/actions.rs` holds the `Action` enum and its name table (`action_from_name`/`action_name`; legacy names accepted such as `goto_file` | `go_to_file` and `gallery_go_to_file`). `Action::Minimize` and `Action::Close` exist in the enum (`:90-91`) and parse from `"minimize"` and `"close"` (`:183-184`), but they are **unexposed**: no `SETTINGS` row offers them and `run_action` (`src/app/input/actions.rs`) has no arm for them — window buttons handle minimize/close directly. Do not add them to the shortcut table without wiring dispatch.
_Avoid_: Window actions, quit action
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/actions.rs`, `src/app/input/actions.rs`.

**Capture Input (`SettingsCapture`)**:
The shortcut-capture dialog (`SettingsCapture` in `src/app/state.rs`, driven by `src/app/settings/row_menu.rs`): armed from a row's scan button or its right-click menu, it owns the dialog while open and suppresses every other app shortcut. It polls in event order (keys, wheel, Mouse Area clicks), folds held ctrl/shift/alt into the captured token (wheel included: `alt+scroll_up`, `ctrl+shift+scroll_left`, …), settles single/double/triple clicks over egui's own 300 ms / 6 px threshold, and only completes a key binding after every held modifier is released. Clicks are ignored for `CAPTURE_START_GRACE_SECS = 0.25` (`row_menu.rs:928`) after arming so the click that opened the modal cannot bind itself; the result is committed with check, cleared with rotate-ccw, or dropped with x. egui's built-in `Ctrl+Q` quit and `Ctrl+Plus`/`Ctrl+Minus`/`Ctrl+0` zoom shortcuts are disabled app-wide so they cannot shadow a captured chord.
_Avoid_: Binding dialog, key recorder
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/settings/row_menu.rs`, `src/app/state.rs`.

**Legacy Binding Migration**:
`migrate_legacy_bindings` (called from `apply_preset_content` in `src/config/defaults.rs` and from legacy `parse_ini`) upgrades old binding shapes. `parse_preset_detailed` records which keys the file actually mentioned (`src/settings_registry/presets.rs:157`), so the `reset_zoom` upgrade runs only when neither `manga_reset_zoom` nor `masonry_reset_zoom` is present, and it appends `mouse_left_double` to a custom binding instead of replacing it. Startup and Settings preset loads go through `apply_preset_content`, and a migrated user preset is rewritten in place (never a built-in) so migrated bindings and new keys persist instead of being re-derived each launch.
_Avoid_: Binding upgrade, rewrite pass
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/config/defaults.rs`, `src/settings_registry/presets.rs`.

**Preset Lifecycle (rename / delete / reset)**:
Settings presets (`src/app/settings/presets.rs` panel, `presets.rs` logic) support create/copy, rename, delete and reset with `sanitize_preset_name`, reserved names, and the built-in rule (`default` is read-only and regenerated). "Reset to Defaults" restores values from the `default` template, and the row right-click menu offers `Reset to Default` with the value it restores (`src/app/settings/row_menu.rs`). `Config::capture`/`apply_values` back the settings window's mirror (`src/app/settings/values.rs`).
_Avoid_: Profile management, preset editor
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/settings/presets.rs`, `src/settings_registry/presets.rs`.

**Theme**:
`theme` (`system` default, `light`, `dark`; Settings tab Appearance → Theme, `AppConsequence::Theme`) installs the `Dark` and `Light` `Visuals` up front (`theme::install_viewer_visuals`, `src/app/theme.rs`): dark keeps egui's neutral dark widget surfaces, light uses the crisp popup/window palette; neither carries the canvas background in `window_fill`/`panel_fill` (the viewer paints `background_color32()` explicitly). Off toggles read against their cards (`toggle_off_track` / `toggle_off_track_hover` are distinct fills; contrast-ratio tests pin it). The native frame theme is re-synced every frame by `windows_env::set_window_dark_titlebar` (`SetWindowTheme`, `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)`, `DWMWA_USE_IMMERSIVE_DARK_MODE`, plus explicit caption/text/border colours on Windows 11 22000+, `WM_NCACTIVATE` repaint, triggered from `WM_SETTINGCHANGE`, never a timer). `background_rgb` (default `0, 0, 0`) is the canvas colour.
_Avoid_: Colour scheme, dark mode flag
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/theme.rs`, `src/windows_env.rs`.

**Settings Sync Rule**:
A setting lives in `src/settings_registry/table.rs` (row) + `src/settings_registry/accessors.rs` (`value_of` / `set_*` arm), with its default in `src/config/defaults.rs`, its byte-identical template entry in `assets/presets/default.ini`, its user-facing documentation in `docs/configuration.md`, and its row in §12 of this glossary. When a key, default, range or label changes, update all of them plus the matching `ARCHITECTURE.md` section in the same change.
_Avoid_: Setting checklist, docs update
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/settings_registry/table.rs`, `assets/presets/default.ini`, `docs/configuration.md`.

---

## 9. Diagnostics, env vars, probes, updater, and packaging

**`env.local`**:
A plain `KEY=VALUE` file **beside the executable** that `src/diag.rs` reads to seed the diagnostic switches (a portable switch, since Explorer launches pass no environment). The documented template is `RIV_DIAG=1`, `RIV_DIAG_DIR=logs` (relative to the exe), `RIV_DIAG_FRAME_MS=16` (slow-frame threshold), `RIV_DIAG_HANG_MS=2000` (hang threshold) and the commented `# RIV_MANGA_TRACE=1`. Only the diag family and `RIV_MANGA_TRACE` come from here; the `RIV_FS_*`/`RIV_ZOOM_TRACE` trace switches are **process-environment only**. When diagnostics are disabled each call site pays a cached `bool` load and nothing else.
_Avoid_: Diag file, local env, .env
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/diag.rs`.

**`RIV_DIAG`**:
The master opt-in forensics switch (from `env.local` or the process env): per-frame stage segments (`update`, `input`, `texture`, `draw`, `schedule`, `present`), breadcrumbs, counters (`Counter::{Frames, SlowFrames, GstProbes, ProbeWaits, ProbeTimeouts, DimAttempts, DimChunks, DimParked, DimFlushed, DimDropped, AlphaFallback}`), a 1-Hz summary, a hang watchdog dumping a snapshot (`RIV_DIAG_HANG_MS`, tick 250 ms, repeat 2 s), a 32 MiB log file with the last 3 kept, `diag_frame_stats` (backlog, visible count, uploads, TTV samples) emitted just before Present, and `diag::trace` records for `chord` placement redirects/settles/re-asserts, `drag` move-loop start/exit/cancel, `rect` DPI targets, `icon` and `frame-theme`. Video work traces through `trace_lazy` (source that answered a thumbnail plus each attempt's time, preroll/seek/first-sample timings, frames delivered vs imported, the rule that blocked or deferred a tile's playback, `solo-upgrade-*` handoff steps).
_Avoid_: Debug mode, verbose log
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/diag.rs`, `src/app/diagnostics/frame_stats.rs`.

**`RIV_MANGA_TRACE`**:
The strip/masonry loader trace switch listed in the `env.local` template (`# RIV_MANGA_TRACE=1`). `src/manga_loader/trace.rs` hooks writes through `diag::trace`/`trace_lazy` so a disabled session formats nothing; it traces demand, decode, probe and revive decisions in the loader. Read from `env.local` (or the process env), unlike the `RIV_FS_*` switches.
_Avoid_: Manga log, loader debug
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/manga_loader/trace.rs`, `src/diag.rs`.

**Process-Environment-Only Trace Switches**:
`RIV_FS_TRACE=1` writes a windowing transition trace to `<exe>/.tmp/fs-trace/state.log` (every rectangle the window was given and in what order, its visibility/Z-order, and what the surrounding frames were laid out for: `ghost` cover prepared/shown/dropped/hidden, `place` posted placements and native maximize, `maximize`, `style`, `erase`, `state`, `watch`). `RIV_FS_AUTOTOGGLE=1` is the driver that toggles fullscreen by itself for that trace. `RIV_FS_FILL_TEST` paints the cover fill a colour nothing else uses so a covered transition's fill can be measured (`src/windows_env.rs`). `RIV_ZOOM_TRACE=1` appends every state transition of the floating zoom stage to `<exe>/.tmp/zoom-trace/state.log` (entry success or failure reason, settling, uncloak under stage, each reveal branch, key-interrupt reveals/cancels, with numeric rectangles, counters and phase names — never paths or names). None of these are read from `env.local`.
_Avoid_: FS debug flag, zoom log
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/windows_env.rs`, `src/app/floating_zoom.rs`, `src/diag.rs`.

**`RIV_LOG` / `RUST_LOG` / `RIV_PUFFIN`**:
`init_runtime_diagnostics()` (`src/app/runtime_diag.rs`) builds the tracing subscriber filter from `RIV_LOG` (falling back to `RUST_LOG`) and reads `RIV_PUFFIN` to enable optional `puffin` profiling scopes (`puffin` 0.19). Tracing targets include `single_instance` at startup and `[gpu]` adapter/backend lines.
_Avoid_: Log level, profiling flag
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/app/runtime_diag.rs`.

**`panic.log`**:
`install_panic_report_hook()` (`src/app/runtime_diag.rs`, chained before `diag::init()` in `bootstrap::main`) writes the panic report to `%TEMP%\rust-image-viewer\panic.log`, beside `device-loss.log`. `--probe-*` runs install the same hook before running.
_Avoid_: Crash log, panic file
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/app/runtime_diag.rs`, `src/app/bootstrap.rs`.

**`device-loss.log`**:
The always-on GPU failure trail (`src/app/device_loss.rs`), independent of `RIV_DIAG`: the first uncaptured error of kind `DeviceLost` or `OutOfMemory` writes `%TEMP%\rust-image-viewer\device-loss.log` with DXGI's `ID3D12Device::GetDeviceRemovedReason` (TDR / driver fault / refused allocation) and the local and non-local VRAM budget and usage, sets the flag `device_lost()` that the frame loop checks before drawing, and logs `[gpu]` adapter/backend/DX12-ness once at startup. Separates "the driver went away" from "the app leaked VRAM".
_Avoid_: GPU crash log, adapter error file
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/app/device_loss.rs`.

**`--probe-video`**:
Headless video decode probe (`src/probe_video.rs`): `rust-image-viewer.exe --probe-video <path> [path...]` short-circuits in `bootstrap::main`, sets `RIV_DIAG=1`, installs the panic hook, initializes diag, runs and exits with its code — deliberately **not** `mark_ui_thread()`, because the probe blocks on purpose. It prints decoder ranks, the autoplugged path, the recorded alpha-fallback reason and whether the decode produced frames, turning the sink on itself because a `windows_subsystem = "windows"` binary launched from Explorer has no console.
_Avoid_: Video test, decode check
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/probe_video.rs`, `src/app/bootstrap.rs`.

**`--probe-gpu` and `--probe-gpu-play`**:
Headless GPU probes (`src/probe_gpu.rs`), also short-circuiting in `bootstrap::main` with a wgpu device held open and no window/input. `--probe-gpu <path|folder>` runs the tile path per file — shell video dimensions, GStreamer dimension probe, first-frame thumbnail, mipmapped texture — and reports the step after which the device was lost (`RIV_GPU_PROBE_THREADS=n` runs them concurrently like decode workers). `--probe-gpu-play` runs the real zero-copy playback path and reports frames delivered, frames imported and VRAM; `RIV_GPU_PROBE_OUTPUT_SIDE=native` removes the native-resolution bound to reproduce the no-frames case; `RIV_GPU_PROBE_BACKEND` selects the backend.
_Avoid_: GPU test, DX12 check
_See_: §10 "Video architecture" in `ARCHITECTURE.md`; `src/probe_gpu.rs`.

**Metrics Overlay (`show_fps`)**:
`src/perf_metrics.rs` (`Metric`, `PerfMetrics`; `hdrhistogram` windows give p95 for `LoadMediaAsyncMs`, `MangaDecodeQueueWaitMs`, `MangaDecodeWorkerMs`, `MangaDecodeResizeMs`, `MangaUploadPassMs`, `MangaUploadTextureMs`, `MasonryLayoutRebuildMs`, `MasonrySpatialRebuildMs`, `MangaVisibleQueryMs`, `MediaIndexLookupMs`, …) plus counters (`DecodedImageCacheHit/Miss`, `MangaVisibleQueryRtree/Linear`, `MangaRetryEnqueued/Rejected/StallHeal`, `SoloImageTextureCacheHit/Miss`, …). The overlay is painted by `src/app/diagnostics/mod.rs` (`fps.rs` samples, `frame_stats.rs` holds per-frame fields): `show_fps` turns it on, `show_fps_update_interval_ms` throttles it, it can anchor to the primary monitor refresh rate, and `FPS_IDLE_RESET_AFTER_MS = 350` (`src/app/mod.rs:2089`) resets the smoothed FPS after idle. The strip/masonry section adds the screen-priority queue as `SQ queued/dropped/re-keyed` (`MangaLoader::screen_priority_stats` → `work_queue::QueueStats`).
_Avoid_: FPS counter, stats panel
_See_: §13 "Observability" in `ARCHITECTURE.md`; `src/perf_metrics.rs`, `src/app/diagnostics/mod.rs`.

**Auto-Update Check (WinHTTP)**:
`src/updater.rs`: one `GET` of `https://github.com/<owner>/<repo>/releases/latest/download/version.txt` — GitHub's stable alias for an asset of the newest release, so no API query, no JSON, no rate limit. `WinHTTP` does the request (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`, 5 s/10 s timeouts); the response is stripped of one leading `v`/`V` and parsed by `parse_version` (three decimal components, pre-release rejected). `request_check` is guarded by `CHECKING`; the UI schedules it on `update_check_interval_hours` (default 6, `Int 1..720`) while `check_for_updates` is on. The interval survives restarts: `note_check` (`updater.rs:73-76`) stamps `state.ini` with `last_update_check_unix` before the request and `crate::updater::time_until_check(&Config)` (`:61-70`) turns that into the next deadline (interval minus age). Manual **Check now** asks immediately and restarts the interval. A found release is stored in `OFFER`; nothing else happens until the chip is clicked.
_Avoid_: Version fetch, update poller
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/updater.rs`, `src/app/update.rs`.

**Installer Variants and Update Install**:
`InstallVariant::{ModernBundled, ModernSeparate, LegacyBundled, LegacySeparate}` maps onto the four installer names the packager produces; the running variant is read from the build itself — `riv_legacy_build` (set by `build.rs` from the `target-cpu`) and the presence of the `gstreamer` folder the bundled installer drops beside the exe — so an AVX2 copy never offers a legacy installer and a bundled copy never offers one that would rip the runtime out. The download writes to `%TEMP%\rust-image-viewer\rust-image-viewer-setup.exe` and is accepted only when ≥ `MIN_INSTALLER_BYTES = 256 KiB` (`updater.rs:44`) and starting with `MZ` (`finish_download`). No process is spawned from a worker: a finished download lands in `READY`, and `poll_updates` on the UI thread starts the installer and closes the viewer; the file on screen travels as a raw `/R="<path>"` argument (only the value is quoted — `${GetOptions}` ignores a quoted option), `.onInstSuccess` starts the new exe with it, and the value survives the UAC re-launch. Layout, zoom and folder position are not carried.
_Avoid_: Update installer, silent update
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/updater.rs`, `src/app/update.rs`, `packaging/nsis/installer.nsi`.

**Update Chip**:
The title-bar chip (`src/app/update.rs`; `UPDATE_CHIP_PAD = 11` pt, `:22`). `update_chip_size` sizes it from its own label (dot inset, gap, padding), and the title-bar cluster reserves exactly `update_chip_width()` before layout so the pill appearing never reflows the window buttons; `update_chip_rect` centres it on the bar rather than on the cluster, and the label's glyphs centre on the dot.
_Avoid_: Update badge, notification dot
_See_: §12 "UI, modes and settings" in `ARCHITECTURE.md`; `src/app/update.rs`, `src/app/ui/titlebar_layout.rs`.

**Packaging and Installers (NSIS)**:
Windows packaging is NSIS-first: `packaging/nsis/installer.nsi` drives the installer, `[package.metadata.packager]` in `Cargo.toml` (`:105-143`) declares product name `Rust Image Viewer`, identifier `dev.rust-image-viewer.app`, `formats = ["nsis"]`, `install-mode = "currentUser"`, icons `assets/icon.ico`, template, appdata paths, and the `file-associations` (Image, Video, Raw — also read by `file_association_groups` in `src/app/platform.rs`); the NSIS template stamps the same `ApplicationID::Set` as `windows_env::claim_taskbar_identity`. WiX/MSI-era installs are migration targets only. `build-installers.ps1` produces two binaries per release — an AVX2 build (`-C target-cpu=x86-64-v3` from `.cargo/config.toml`) and a `-legacy` x86-64-v2 build (overridden via `RUSTFLAGS`); `build.rs` embeds the icon resource, build commit and the `riv_legacy_build` cfg and delay-loads the GStreamer DLLs. `Stop-RunningApp` lives in `scripts/build-release.ps1` / `build-installers.ps1` (never in `build.rs`, which cannot tell `cargo test --release` from a release build).
_Avoid_: Setup wizard, MSI build
_See_: §14 "Performance catalogue" in `ARCHITECTURE.md`; `packaging/nsis/installer.nsi`, `Cargo.toml`, `build-installers.ps1`, `build.rs`.

**`LICENSES/` and Attribution**:
All third-party material lives under `LICENSES/`: the generated manifest `LICENSES/THIRD-PARTY.md`, the SPDX texts beside it, dependency NOTICE files in `LICENSES/notices/`, and texts nothing in the dependency tree references (the bundled GStreamer runtime's LGPL) in `LICENSES/extra/`. The manifest's links are relative so the directory travels as one unit into the installer; `LICENSES/extra/` is a subfolder because `cargo tribute` prunes a flat file named after an unused SPDX id. **Generated — do not hand-edit:** regenerate via `generate-attribution.ps1` (the supported entry point: it wraps `cargo tribute` and appends the GStreamer runtime section; a bare `cargo tribute` leaves the manifest links wrong).
_Avoid_: License file, notices folder
_See_: §16 "Reading order" in `ARCHITECTURE.md`; `LICENSES/THIRD-PARTY.md`, `generate-attribution.ps1`.

**CI Release Guards and Workflows**:
`.github/workflows/deploy.yml`, `manual-deploy.yml` and `test-deploy.yml` are tag-gated (test-deploy runs the deploy guards as a test). They require a column-0 `## [<ver>]` (or `## [v<ver>]`) heading in `CHANGELOG.md` matching `Cargo.toml`'s `version`, with a non-empty body before the next `## [`; keep `### Added` / `### Changed` / `### Fixed` bullets concise and user-facing. They build with GStreamer 1.28.9 and run `cargo fmt --all -- --check`; `cargo test`; `cargo clippy --all-targets` is not enforced (the tree carries pre-existing clippy diagnostics, so `.githooks/pre-commit` skips clippy on purpose).
_Avoid_: Release script, pipeline check
_See_: §16 "Reading order" in `ARCHITECTURE.md`; `.github/workflows/deploy.yml`, `CHANGELOG.md`, `Cargo.toml`.

**Tests, Sandbox and Hooks**:
`cargo test` runs inline `#[test]` modules under `src/` (no separate top-level tests or crates directory exists; `benches/` is empty): **986 `#[test]`, 0 `#[tokio::test]`, 12 `#[ignore]` across 54 files** at HEAD (top files: `src/app/tests.rs` 276/1 ignored, `src/video_player/tests.rs` 88, `src/manga_loader/tests.rs` 74/1, `src/viewer_mode.rs` 44, `src/windows_env.rs` 41, `src/config/tests.rs` 41, `src/app/floating_zoom.rs` 38/1, `src/settings_registry/tests.rs` 36, `src/image_loader/tests.rs` 30/2, `src/image_metadata/tests.rs` 24, `src/app/settings/row_menu.rs` 23, `src/metadata_cache/tests.rs` 23, `src/texture_upload.rs` 18, `src/window_geometry.rs` 16, `src/video_player/subtitles.rs` 16, `src/video_player/container_subtitles.rs` 11, `src/app/theme.rs` 11, `src/app/stash/geometry.rs` 11, `src/wgpu_shaders/scaling.rs` 11/1, `src/diag.rs` 10). Raw-corpus tests are opt-in via `RIV_RAW_CORPUS_DIR`, `RIV_RAW_SAMPLES_DIR`, `RIV_TEST_SAMPLES_DIR`, `RIV_BIG_SAMPLE`. Tests never touch the live profile: `src/app_dirs.rs` resolves the config directory to a per-process temp sandbox because `ImageViewer::default()` calls `Config::load()` and `Drop` saves the active preset back. Hooks are opt-in (`git config core.hooksPath .githooks`): `.githooks/pre-commit` runs the fmt check (`RIV_SKIP_PRECOMMIT=1` skips it); `prepare-commit-msg` and `pre-push` block profile-directory path leaks in messages and tracked files; `post-checkout` writes the machine-local shared-target / thin-release config (`riv.targetDir`, `riv.releaseLto`).
_Avoid_: Unit suite, test harness
_See_: §16 "Reading order" in `ARCHITECTURE.md`; `src/app_dirs.rs`, `.githooks/`, `src/app/tests.rs`.

**Build Profiles and Toolchain**:
Rust 2021, `rust-version = "1.99"`, single bin `rust-image-viewer` at `src/main.rs` (no `[workspace]`, no `[lib]`). `[profile.release]`: `opt-level = 3`, `lto = true`, `codegen-units = 16`, `panic = "abort"`, `strip = true`; `[profile.release.build-override]` `opt-level = 1`, `codegen-units = 16`; `[profile.dev]` `opt-level = 1`; `[profile.release-fast]` inherits release with `lto = "thin"`, `codegen-units = 4`. `[features] default = []`; `mimalloc-allocator = ["dep:mimalloc"]`, `turbojpeg = ["dep:turbojpeg"]` are optional and off in default/CI builds. `.cargo/config.toml` compiles for `-C target-cpu=x86-64-v3` (the legacy installer overrides via `RUSTFLAGS`). `cargo build --release` needs the GStreamer 64-bit MSVC runtime and development package (`PKG_CONFIG_PATH` to its `lib\pkgconfig` when `pkg-config` does not find it).
_Avoid_: Release settings, build flags
_See_: §15 "Third-party crate map" in `ARCHITECTURE.md`; `Cargo.toml`, `.cargo/config.toml`, `build.rs`.

---

## 10. Invariants and traps for agents

1. **Never block the UI thread.** The frame loop (`src/app/app_loop.rs`) may poll results and upload textures; it may not list a directory, decode, probe metadata, wait on GStreamer or write cache files. Push work through the coordinators (`src/app/workers.rs`), `WorkQueue`/`MangaLoader` workers, `src/async_runtime.rs`, or the metadata writer. Newer work supersedes older work (latest-only coordinators; `WorkQueue` re-keying); the title bar never calls `fs::metadata` per frame (`src/app/files/size.rs`).
2. **Tests never touch the live profile.** `src/app_dirs.rs` resolves the config dir to a per-process temp sandbox in test builds because `ImageViewer::default()` calls `Config::load()` and `Drop` saves the active preset back. Keep that isolation; never point a test at the real `%APPDATA%`/`%LOCALAPPDATA%`.
3. **`assets/presets/default.ini` is byte-identical to render output.** It must equal `render_preset("default", true, capture(&Config::default()))` (`default_asset_is_byte_identical_to_render` in `src/settings_registry/tests.rs`). Never hand-edit it; regenerate by rendering. `assets/config.ini` is a legacy migration reference only — never load it as live config.
4. **The preset parser ignores `[section]` headers.** `parse_preset_detailed` (`src/settings_registry/presets.rs:157`) skips every `[section]` line and resolves keys globally; the legacy `Config::parse_ini` uses `IniSection` only to gate `INI_ALIASES` rows. A key that must also work from a legacy `config.ini` needs an `INI_ALIASES` row or it is silently ignored there. Adding a setting means: one entry in `src/settings_registry/table.rs`, one arm in `value_of` and one in the matching `set_*` in `accessors.rs`, the default in `src/config/defaults.rs`, the template line in `assets/presets/default.ini`, `docs/configuration.md`, and §12 of this glossary. `id` equals the table index — a new entry renumbers the tail, so `src/settings_registry/api.rs` ids move with it.
5. **`slider_only` ints are a slider bound, not a value bound.** For `SettingKind::Int { min, max, slider_only: true, hard_min }` the number box and a preset file accept anything down to `hard_min`; a typed `10000` for `max_decode_megapixels` really is a 10000 MP limit (`ABSOLUTE_MAX_DECODED_PIXELS` is the only backstop). Decode-limit changes reach decoder threads only through the `AppConsequence` atomics in `image_loader/budget.rs`, `large_decode.rs`, `memory_budget.rs` — never read `&Config` on a worker.
6. **Only four keys are `Applies::Restart`:** `startup_window_mode`, `single_instance`, `vsync`, `metadata_cache_max_size_mb`. Everything else is live-applied; do not add a fifth RESTART key without checking `AppConsequence` through `apply_values`.
7. **Never delete the deprecated `gallery_*` aliases.** They map to canonical `masonry_*` keys through `deprecated_gallery_alias` (`src/settings_registry/presets.rs:22-45`) and `Action` parsing; `gallery_*` does not mean "Gallery layout only".
8. **Mode predicates are narrower than their names.** `is_manga()` and `is_strip()` are `Mode::Strip` only; `is_fullscreen()` is **true for Strip** as well as `FullscreenSolo`; `is_solo()` is true for both `FloatingSolo` and `FullscreenSolo`; `is_masonry()` includes `Gallery`; use `is_solo_fullscreen()`, `is_true_masonry()` and `is_gallery()` for the precise questions. Name the modes as in §0 (Floating Solo / Solo Fullscreen / Strip / Borderless or Windowed fullscreen), not "fullscreen" alone.
9. **Stashing is marking.** `marked_files` and `StashState.entries` are the same set during a session (`stash_remember_paths` writes both; `stash_forget_paths` removes both), and `marked_files = entries.keys()` on startup (`load_stash_from_disk`). `StashState.selection` is a separate UI multi-selection. `StashAction::DeleteFromStash` ("Remove from Stash") keeps the file; `StashAction::Delete` / `marked_file_delete` delete to the Recycle Bin — do not blur them.
10. **Deletion goes through the Recycle Bin, undo is RAM-only.** Use the `trash` crate (`src/app/platform.rs`); `HistoryAction::DeleteToRecycle` undo verifies the items are still in the Recycle Bin before restoring; `HISTORY_LIMIT = 64` (`src/app/history.rs:19`) means the undo stack does not survive a restart. File-mutation history is not folder navigation history and not folder travel state.
11. **Never serve GIFs from `decoded_image_cache` and never cache one frame of an animation.** GIF (over 1 GiB full-decode budget uses the 72-frame window), animated WebP and APNG stream from their own workers; a cached single frame breaks playback.
12. **`metadata_cache.redb` holds no thumbnails.** It stores dimensions + file-type code + animated flag + `probe_flags` only. Bump `SCHEMA_VERSION` and/or `DIMENSION_RECORD_EPOCH` when the record shape or meaning changes (`DIMENSION_RECORD_EPOCH = 2` makes pre-epoch video dimensions miss and re-probe; image dimensions stay). A lookup only trusts flags that satisfy its `MetadataOptions`; dimension probes use `for_dimension_probe` (no ICC). Writes go through the writer thread; shutdown must drain `CACHE_WRITE_ACTIVE`; tests use `src/metadata_cache/test_hooks.rs`.
13. **All cache keys go through `cache_key::key`.** Use the right `KeyScope`: `Bare` must stay byte-identical to redb keys, `TextureSide(side)` appends `#ts{side}`, `TravelLayout(layout)` appends `#{layout}` (`long_strip` / `masonry`; Gallery travels under `Masonry`). `file_identity` supplies the size+mtime stamp caches validate against.
14. **No persistent thumbnails.** Folder placeholder cards and modal thumbnails live only in RAM; do not add thumbnail tables to `metadata_cache.redb` or any other on-disk cache.
15. **`MangaTextureCache` evicts by bytes only.** `MANGA_CACHE_MIN_ENTRIES = 64` / `MAX = 1024` are prefetch sizing hints, not an eviction cap; resident bytes are a running total updated by every insert/remove/replacement/tiled-slot mutation (O(1)); tiled slots mutate only via `set_tiled_slot_gpu` and `evict_tiled_*`. The budget is `texture_cache_vram_limit_mb` (default 1024 MiB), applied with `set_max_bytes`.
16. **`loading_indices` and the priority queue are load-bearing.** Insert the `loading_indices` mark *before* `scheduler.submit()` wakes the coordinator, and clear it through the RAII guard on every exit path — the reverse order strands a tile as "loading" forever. Re-key the pending queue every frame the visible set changes (`manga_retarget_pending_loads`), drop work outside the keep window plus `SCREEN_DROP_RADIUS_SCREENS = 2` and clear its mark.
17. **The scroll settle is an `f64` contract.** Keep `manga_scroll_exact_offset: Option<f64>` and its auto-resync from the `f32` field (layout clamp, scrollbar drag, tests); interior snapping uses the flat `INTERIOR_SNAP_POSITION_EPSILON = 0.05`, boundary snapping its `max_scroll*EPSILON*4` tolerance. Collapsing to `f32` makes the spring stall one ULP from target at deep offsets (≥ 2^16 px) and returns "still animating" forever.
18. **`manga_navigation_active_for_heavy_work()` drives every heavy-work stand-down** (uploads, refine passes, mipmap upgrades, folder thumbnails), and `manga_settle_upgrade_wake()` must include the `manga_settle_debounce_remaining()` term — without it the idle loop parks through the settle expiry and the full-quality upgrade never starts.
19. **Uploads only through `texture_upload::upload`.** Off-UI `ColorImage` conversion is `rgba_slice_to_color_image`/`rgba_vec_to_color_image`; never mutate a retained placeholder, a streamed-frame sentinel (`texture_frame == usize::MAX`) or a handle shared with `solo_image_texture_cache` in place; respect `MAX_UPLOAD_RGBA_BYTES = 256 MiB` and `UploadKind`'s `KindRule`.
20. **Video surfaces are mutually exclusive per key.** `upload_gpu_video_frame` clears the opposite kind (D3D vs NV12) and RGBA clears both; `VideoSurfaceKey` has exactly 5 variants (`Solo`, `SoloUpgrade`, `Manga(usize)`, `Stash`, `Transition`) — do not drop `SoloUpgrade` or `Transition`. `GpuVideoSurfaceKind` is what the draw path queries.
21. **Respect the decoder gates.** `HARDWARE_DECODE_MAX_SIDE = 4096` runs before the first pipeline (larger streams never touch hardware; a 4096x6216 level-6 H.264 stream can fault the driver); `MAX_VIDEO_GPU_SIDE = 4096` bounds native-resolution GPU surfaces; `RestoreDecoderRanks` scopes per-load rank changes and `reinstate_demotions_since` undoes them once the pipeline exists. Silent decoders are remembered for 10 minutes (`SILENT_DECODERS`), and `MAX_DECODER_ATTEMPTS = 8` plus the "retired a new decoder" progress rule stop infinite retries.
22. **Attempt counts are sacred.** `request_visible_retry()` and the stall-heal `RetryRepair::ResetState` must preserve the per-index attempt count in `backoff.rs`; zeroing it makes a corrupt file loop forever. `VIDEO_THUMBNAIL_REVIVE_MAX = 2` (1 s then 2 s revives) is the ceiling `is_retry_settled` checks before marking a tile unloadable and painting the X.
23. **First-frame order is software GStreamer → OS shell → hardware GStreamer**, with shell-only when the GStreamer runtime is unavailable; probe pipelines set `uridecodebin::force-sw-decoders`. Thumbnail PAR/rotation handling, the BT.601/709/2020 matrix and limited-range expansion must match playback and `nv12_video.wgsl`, or a thumbnail and the first played frame disagree. The waits are fixed: 1500 ms initial / 3000 ms post-seek / 2500 ms fallback / 8 s Paused `set_state`.
24. **Subtitles never go through `playbin`.** `PLAY_FLAG_TEXT` stays off; sidecars and sparsely extracted embedded cues (MKV/WebM/MP4/M4V/MOV) are in-memory cue lists on `stream_time`, and a track/sidecar switch is a cue-list swap on the control thread. Exact ASS is the separate `assrender` micro-pipeline (`src/video_player/ass_renderer.rs`) driven from the UI thread; any failure falls back to the egui overlay, never to a stalled video.
25. **Covered-transition order is the feature.** Cover on screen + `DwmFlush` before cloaking; uncloak the main window *under* the still-covering ghost, then hide the ghost after `GHOST_UNCLOAK_HOLD = 50 ms` (one painted frame); generation-tag the 500 ms safety timer; gate everything on `startup_window_shown`, `startup_window_cloaked`, `IsWindowVisible` and `DWMWA_CLOAKED`. Never start a nested covered transition (`CoveredCallGuard`).
26. **Physical pixels vs logical points.** `src/window_geometry.rs`, `src/windows_env.rs` and secondary-window geometry are physical pixels; `ViewportBuilder` inner size/position and layout tolerances are logical points. One final DPI rectangle is computed before winit handles `WM_DPICHANGED`; the pre-scaled rectangle is never recorded as settled; `WM_GETMINMAXINFO` is left to the shell during a chord.
27. **The `WH_KEYBOARD_LL` hook is narrow and hot.** It runs on the UI thread that pumps messages, acts only when this app's foreground window matches the process PID, touches only Win+Left/Right/Up, and must not take locks or allocate. Never route ordinary egui/input shortcuts through it or add other keys to it.
28. **Do not re-land reverted experiments without new evidence.** `static-dxc` (`7ec92ac` → reverted by `f3bbf95`; `wgpu = "30.0"`, no features), default `turbojpeg` + NASM (`c114c00` → reverted by `db8d86c`; `default = []`, turbojpeg optional), and the `27c36b3` trim (JPEG XL/`webp` zune features, eframe `links`, tokio `net`, duplicate icon bytes — 52 packages removed) are settled.
29. **Generated files are never hand-edited.** `LICENSES/THIRD-PARTY.md` and the texts beside it are regenerated with `generate-attribution.ps1` (it wraps `cargo tribute` and appends the GStreamer runtime section); a bare `cargo tribute` leaves the manifest links wrong.
30. **No path leaks and no personal names.** Tracked files (code, comments, tests, fixtures, docs, commit messages) must not contain absolute user, home or drive-letter paths or real personal data; use `<user>` or repo-relative paths. Keep format lists in sync: `SUPPORTED_IMAGE_EXTENSIONS` / `SUPPORTED_VIDEO_EXTENSIONS` (`src/image_loader/types.rs`), `RAW_IMAGE_EXTENSIONS` (`src/image_loader/constants.rs`) and `Cargo.toml`'s packager `file-associations` (read by `file_association_groups` in `src/app/platform.rs`).
31. **The `CHANGELOG.md` CI contract is exact.** Column-0 `## [<ver>]` (or `## [v<ver>]`) matching `Cargo.toml`'s `version`, with a non-empty body before the next `## [`; `### Added` / `### Changed` / `### Fixed` bullets are concise and user-facing.
32. **Env vars have two homes.** Only the `RIV_DIAG` family (`RIV_DIAG`, `RIV_DIAG_DIR`, `RIV_DIAG_FRAME_MS`, `RIV_DIAG_HANG_MS`, `RIV_MANGA_TRACE`) is read from `env.local`; `RIV_FS_TRACE`, `RIV_FS_AUTOTOGGLE`, `RIV_FS_FILL_TEST`, `RIV_ZOOM_TRACE` and the `RIV_GPU_PROBE_*` knobs are process-environment only. A disabled diag session must pay one cached `bool` load per call site — keep trace formatting behind `trace_lazy`/`enabled()`.

---

## 11. Where to change what (module map)

| Area | Module(s) | Start with |
| --- | --- | --- |
| Process entry, single instance, diag init, startup prewarm | `src/main.rs`, `src/app/bootstrap.rs`, `src/single_instance.rs`, `src/app/startup_prewarm.rs`, `src/app/runtime_diag.rs` | §3 "Startup to first paint", §1 of this glossary |
| Per-frame order | `src/app/app_loop.rs` | §4 "Frame loop" |
| `ImageViewer` state, associated consts, owned state types | `src/app/mod.rs`, `src/app/state.rs`, `src/app/cache_state.rs`, `src/app/core_state.rs` | §2 "Codebase map" |
| Solo media open path, placeholders, prewarm adoption | `src/app/media/load.rs`, `src/app/media/swap.rs`, `src/app/media/solo_load.rs` | §5 "Solo media pipeline" |
| Solo texture cache, LOD, neighbour probe, image draw | `src/app/solo/` (`textures.rs`, `lod.rs`, `probe.rs`), `src/app/ui/texture.rs`, `src/app/ui/draw_image.rs` | §5 "Solo media pipeline", §8 "Cache hierarchy" |
| Directory index, folder list/browse/breadcrumbs, folder-jump loading card | `src/media_index.rs`, `src/app/folder/` (`list.rs`, `browse.rs`, `breadcrumbs.rs`, `history.rs`, `loading.rs`, `scan.rs`) | §4 "Frame loop", §5 "Solo media pipeline" |
| Static decode: zune fast paths, libwebp, optional turbojpeg, `image` fallback | `src/image_loader/decode_static.rs`, `src/image_loader/zune.rs`, `src/image_loader/webp_native.rs`, `src/image_loader/turbojpeg_decode.rs`, `src/image_loader/image_decode.rs`, `src/image_loader/load.rs`, `src/image_loader/reader.rs` | §9 "Image and animation architecture" |
| Camera RAW: WIC decode + pure-Rust preview | `src/image_loader/wic_raw.rs`, `src/image_loader/raw_preview.rs`, `src/image_loader/exif.rs` | §9 "Image and animation architecture" |
| Decode limits, RAM guard, large-decode gate, EXIF thumbnail | `src/image_loader/budget.rs`, `src/image_loader/large_decode.rs`, `src/image_loader/memory_budget.rs`, `src/image_loader/exif.rs` | §9 "Image and animation architecture" |
| GIF, animated WebP, APNG, shared animation interface | `src/image_loader/gif_decode.rs`, `src/image_loader/webp_stream.rs`, `src/image_loader/webp_frames.rs`, `src/image_loader/apng.rs`, `src/image_loader/animation.rs`, `src/image_loader/anim_stream.rs`, `src/image_loader/constants.rs` | §9 "Image and animation architecture" |
| Image metadata pipeline (EXIF/IPTC/XMP/C2PA/ICC/MakerNotes) | `src/image_metadata/` (`extract.rs`, `exif_parse.rs`, `iptc.rs`, `xmp.rs`, `c2pa.rs`, `icc.rs`, `makernotes.rs`, `apply.rs`, `cache.rs`, `types.rs`) | §9 "Image and animation architecture" |
| Persistent dimension cache (redb), RAM mirror, writer, shutdown | `src/metadata_cache/` (`api.rs`, `backend.rs`, `cache.rs`, `detect.rs`, `encode.rs`, `file_type.rs`, `flags.rs`, `global.rs`, `open.rs`, `records.rs`, `shutdown.rs`, `stats.rs`, `writer.rs`) | §8 "Cache hierarchy" |
| Cache keys and identity | `src/cache_key.rs` | §8 "Cache hierarchy" |
| Settings registry: table, kinds, apply, accessors, guards | `src/settings_registry/table.rs`, `src/settings_registry/types.rs`, `src/settings_registry/api.rs`, `src/settings_registry/accessors.rs`, `src/settings_registry/guards.rs`, `src/settings_registry/text.rs` | §12 "UI, modes and settings" |
| Presets, `state.ini`, legacy `config.ini` migration, INI parser | `src/settings_registry/presets.rs`, `src/config/io.rs`, `src/config/state_file.rs`, `src/config/parse_ini.rs`, `src/config/ini_aliases.rs`, `src/config/ini_sections.rs`, `src/config/defaults.rs`, `src/config/paths.rs`, `src/config/config_struct.rs`, `src/config/types.rs`, `src/config/ini_text.rs` | §12 "UI, modes and settings" |
| Settings window, row menu, Capture Input | `src/app/settings/` (`modal.rs`, `tabs.rs`, `rows.rs`, `widgets.rs`, `values.rs`, `presets.rs`, `actions.rs`, `row_menu.rs`) | §12 "UI, modes and settings" |
| Bindings, actions, shortcuts, wheel steps, numpad | `src/config/bindings.rs`, `src/config/binding_text.rs`, `src/config/keys.rs`, `src/config/actions.rs`, `src/app/input/` (`input.rs`, `bindings.rs`, `actions.rs`, `shortcuts.rs`, `numpad.rs`) | §12 "UI, modes and settings" |
| Windows native layer, geometry, covered transitions, native drag, DPI | `src/windows_env.rs`, `src/window_geometry.rs`, `src/app/window/` (`display.rs`, `fullscreen.rs`, `layout.rs`, `layout_apply.rs`, `rects.rs`, `drag.rs`, `monitor.rs`, `autosize.rs`, `startup.rs`, `title.rs`) | §12 "UI, modes and settings", §3 "Startup to first paint" |
| Floating zoom stage | `src/app/floating_zoom.rs`, `src/app/window/floating_zoom_driver.rs`, `src/windows_zoom_stage.rs` | §12 "UI, modes and settings" |
| Modes, titlebar latches, strip return, solo detour | `src/viewer_mode.rs`, `src/app/window/fullscreen.rs`, `src/app/manga/mode_toggle.rs`, `src/app/manga/toggle.rs`, `src/app/manga/strip_return.rs`, `src/app/fullscreen/` (`view_state.rs`, `orientation.rs`, `long_strip.rs`) | §12 "UI, modes and settings" |
| Strip/Masonry loader: demand, coordinator, decode, tiling, cache, revive | `src/manga_loader/` (`loader.rs`, `ctor.rs`, `coordinator.rs`, `decode.rs`, `demand.rs`, `demand_types.rs`, `prefetch.rs`, `take.rs`, `queries.rs`, `dim_base.rs`, `probe_dims.rs`, `states.rs`, `retry.rs`, `retry_visible.rs`, `backoff.rs`, `revive.rs`, `probe_gate.rs`, `tiling.rs`, `texture_cache.rs`, `cache_control.rs`, `budget.rs`, `limits.rs`, `constants.rs`, `trace.rs`, `types.rs`) | §6 "Multi-item fullscreen: Long Strip and Masonry" |
| Strip/Masonry UI: layout, uploads, draw, scroll, focus, video tiles | `src/app/manga/` (`draw.rs`, `draw_item.rs`, `demand.rs`, `process_loads.rs`, `mailbox.rs`, `upload.rs`, `spatial.rs`, `visible_index.rs`, `scroll.rs`, `scroll_input.rs`, `masonry_layout.rs`, `masonry_lod.rs`, `lod.rs`, `lod_preload.rs`, `preload_meta.rs`, `preload_queue.rs`, `hit_test.rs`, `enter.rs`, `focus.rs`, `anim.rs`, `autoscroll.rs`, `page_nav.rs`, `retry.rs`, `runtime.rs`, `suspend.rs`, `cache.rs`, `chrome.rs`, `layout_cache.rs`, `layout_height.rs`, `media_type.rs`, `mode_state.rs`, `video_*.rs`) | §6 "Multi-item fullscreen: Long Strip and Masonry" |
| Masonry dimension bookkeeping, folder snapshots | `src/app/masonry/dim_cache.rs`, `src/app/masonry/mod.rs` | §6 "Multi-item fullscreen: Long Strip and Masonry" |
| Visible-item queries (linear vs R-tree) | `src/manga_spatial.rs`, `src/app/manga/spatial.rs` | §7 "Visible-item queries" |
| Video pipeline, decoder rank policy, seek, frames, tracks | `src/video_player/` (`player.rs`, `player_init.rs`, `create.rs`, `decoders.rs`, `demotions.rs`, `candidates.rs`, `caps.rs`, `env.rs`, `gst_threads.rs`, `player_seek.rs`, `player_frames.rs`, `player_tracks.rs`, `player_transport.rs`, `player_volume.rs`, `state.rs`, `alpha.rs`, `container_guard.rs`, `bus_errors.rs`, `control.rs`, `d3d11.rs`, `d3d12.rs`, `format.rs`, `labels.rs`, `limited_range.rs`, `properties.rs`, `types.rs`) | §10 "Video architecture" |
| Video thumbnail / first-frame extraction | `src/app/video/first_frame.rs`, `src/video_thumbnail.rs`, `src/first_frame.rs` | §10 "Video architecture" |
| Video focus, resume, staged Solo upgrade, handoff | `src/app/video/resume.rs`, `src/app/video/nav.rs`, `src/app/video/controls.rs`, `src/app/video/seekbar.rs`, `src/app/video/seek_mode.rs`, `src/app/video/tracks.rs`, `src/app/video/state.rs`, `src/app/media/solo_load.rs`, `src/app/manga/video_focus.rs`, `src/app/manga/video_load.rs`, `src/app/manga/video_safety.rs`, `src/app/manga/video_textures.rs`, `src/app/manga/video_visibility.rs`, `src/app/manga/video_controls.rs`, `src/app/workers.rs` | §10 "Video architecture" |
| Subtitles: parser, sparse extraction, overlay, exact ASS | `src/video_player/subtitles.rs`, `src/video_player/container_subtitles.rs`, `src/video_player/ass_renderer.rs`, `src/app/video/subtitle_overlay.rs` | §10 "Video architecture" |
| GPU shaders and video surfaces | `src/wgpu_shaders/` (`mod.rs`, `scaling.rs`, `scaling_fast.wgsl`, `scaling_lanczos3.wgsl`, `scaling_lanczos2.wgsl`, `nv12_video.rs`, `nv12_video.wgsl`, `d3d_video.rs`, `d3d_video.wgsl`) | §11 "Rendering and GPU shaders" |
| Texture upload policy, mipmaps, size ceiling | `src/texture_upload.rs` | §12 "UI, modes and settings" |
| GPU probes, video probe, diag forensics, device loss | `src/probe_gpu.rs`, `src/probe_video.rs`, `src/diag.rs`, `src/app/device_loss.rs`, `src/app/diagnostics/` (`fps.rs`, `frame_stats.rs`, `mod.rs`) | §13 "Observability" |
| Marks, Stash, clipboard, delete/rename, undo/redo, dialogs | `src/app/files/` (`marks.rs`, `mark_selection.rs`, `clipboard.rs`, `menu.rs`, `rename.rs`, `shortcuts.rs`, `size.rs`, `location.rs`), `src/app/stash/` (`draw.rs`, `open.rs`, `store.rs`, `selection.rs`, `menu.rs`, `nav.rs`, `preview.rs`, `details.rs`, `geometry.rs`), `src/app/history.rs`, `src/app/dialogs/` (`confirm.rs`, `history.rs`, `window.rs`, `metadata.rs`, `preview.rs`, `thumbnails.rs`, `exit.rs`) | §12 "UI, modes and settings" |
| Solo navigation, edge zones, goto file | `src/app/navigation.rs`, `src/app/ui/texture.rs`, `src/app/input/actions.rs`, `src/app/input/bindings.rs` | §12 "UI, modes and settings", §3 of this glossary |
| Theme, title bar, chrome text, overlays, icons, app icon | `src/app/theme.rs`, `src/app/ui/` (`titlebar.rs`, `titlebar_layout.rs`, `overlays.rs`, `pointer.rs`, `chrome_text.rs`, `controls.rs`, `icons.rs`, `menu.rs`, `animation.rs`, `fab.rs`, `floating_resize.rs`, `mark_chip.rs`, `zoom.rs`, `zoom_at.rs`, `zoom_steps.rs`, `app_icon.rs`) | §12 "UI, modes and settings" |
| Help tab, shortcut help labels | `src/app/help/` (`tab.rs`, `labels.rs`), `src/app/dialogs/exit.rs` | §12 "UI, modes and settings" |
| Auto-update check, installer, update chip | `src/updater.rs`, `src/app/update.rs` | §12 "UI, modes and settings" |
| Metrics overlay and perf counters | `src/perf_metrics.rs`, `src/app/diagnostics/`, `src/app/manga/visible_index.rs` | §13 "Observability" |
| Async runtime, work queue | `src/async_runtime.rs`, `src/work_queue.rs` | §6 "Multi-item fullscreen: Long Strip and Masonry" |
| Packaging, icon, attribution, CI, release guards | `packaging/nsis/installer.nsi`, `Cargo.toml` (`[package.metadata.packager]`), `build.rs`, `build-installers.ps1`, `scripts/build-release.ps1`, `generate-attribution.ps1`, `.github/workflows/`, `LICENSES/` | §14 "Performance catalogue", §16 "Reading order" |
| Test sandbox, hooks, unit tests | `src/app_dirs.rs`, `.githooks/`, `src/app/tests.rs`, `src/app/floating_zoom.rs`, `src/viewer_mode.rs`, `src/config/tests.rs`, `src/settings_registry/tests.rs`, `src/manga_loader/tests.rs`, `src/video_player/tests.rs`, `src/image_loader/tests.rs`, `src/image_metadata/tests.rs`, `src/metadata_cache/tests.rs` | §16 "Reading order", §13 "Observability" |

---

## 12. Quick config-key index

> Every editable setting: **201 keys**, all declared in `src/settings_registry/table.rs` (`SETTINGS`) and templated in `assets/presets/default.ini`. Columns: **Key** — `snake_case` preset `.ini` key; **Default** — the exact value in `assets/presets/default.ini`; **Type / range** — `bool`, float/int bounds, enum values, RGB `r, g, b`, `key`, `modifier`, `binding` or `binding list` (`slider-only` = the slider stops at the range while a typed or preset value is honoured down to `hard_min`, see §8); **Group** — the card inside the tab; **Meaning** — the registry's UI label (Title Case), with **RESTART** marking the four `Applies::Restart` keys. Sub-headings group rows by `SettingsTab` with per-tab counts. Shortcut defaults are binding lists (`space`, `ctrl+scroll_up`, `mouse_right`, …); `key` rows (`mark_file`, `manga_mark_file`, `masonry_mark_file`) hold one key and `modifier` rows (`toggle_mark_file`, `manga_toggle_mark_file`, `masonry_toggle_mark_file`) one modifier.

### General tab (6 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `controls_hide_delay` | `0.5` | float 0.1..10.0 | Hiding | Controls hide delay (s) |
| `bottom_overlay_hide_delay` | `0.5` | float 0.1..10.0 | Hiding | Bottom overlay hide delay (s) |
| `cursor_idle_hide_delay` | `3` | float 0.0..60.0 | Hiding | Cursor idle hide delay (s) |
| `double_click_grace_period` | `0.5` | float 0.1..1.2 | Input | Double-click grace period (s) |
| `check_for_updates` | `true` | bool | Updates | Check for updates automatically |
| `update_check_interval_hours` | `6` | int 1..720 | Updates | Update check interval (hours) |

### Appearance tab (9 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `background_rgb` | `0, 0, 0` | RGB `r, g, b` | Colors | Background color |
| `marked_file_border_rgb` | `94, 214, 255` | RGB `r, g, b` | Colors | Marked file border color |
| `masonry_items_per_row` | `5` | int 2..100 | Masonry | Items per row |
| `masonry_items_per_row_max` | `10` | int 2..100 | Masonry | Max items per row |
| `show_loading_spinners` | `true` | bool | Overlays | Show loading spinners |
| `theme` | `system` | enum: `system` / `light` / `dark` | Theme | Theme |
| `solo_navigation_loading_delay_ms` | `500` | int 0..5000 | Overlays | Navigation loading overlay delay (ms) |
| `solo_navigation_loading_overlay_opacity` | `33` | int 0..100 | Overlays | Navigation loading overlay opacity |
| `manga_play_button_opacity` | `33` | int 0..100 | Play button | Play button opacity |

### ZoomScroll tab (16 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `zoom_animation_speed` | `20` | float 0.0..60.0 | Zoom | Zoom animation speed (1/s) |
| `precise_rotation_step_degrees` | `2` | float 0.1..45.0 | Rotation | Precise rotation step (°) |
| `zoom_step` | `1.02` | float 1.01..2.0 | Zoom | Zoom step |
| `ctrl_scroll_up_pan_speed_px_per_step` | `20` | float 0.1..1000.0 | Modifier wheel pan | Ctrl + scroll up pan speed (px) |
| `ctrl_scroll_down_pan_speed_px_per_step` | `20` | float 0.1..1000.0 | Modifier wheel pan | Ctrl + scroll down pan speed (px) |
| `shift_scroll_up_pan_speed_px_per_step` | `20` | float 0.1..1000.0 | Modifier wheel pan | Shift + scroll up pan speed |
| `shift_scroll_down_pan_speed_px_per_step` | `20` | float 0.1..1000.0 | Modifier wheel pan | Shift + scroll down pan speed |
| `max_zoom_percent` | `1000` | float 10.0..100000.0 | Zoom | Max zoom (%) |
| `scroll_vertical_power` | `1` | float 0.1..10.0 | Wheel scroll | Scroll up/down power |
| `scroll_horizontal_power` | `1` | float 0.1..10.0 | Wheel scroll | Scroll left/right power |
| `scroll_vertical_max_steps_per_event` | `6` | float 1.0..25.0 | Wheel scroll | Scroll up/down max steps per event |
| `scroll_horizontal_max_steps_per_event` | `6` | float 1.0..25.0 | Wheel scroll | Scroll left/right max steps per event |
| `scroll_vertical_points_per_tick` | `50` | float 10.0..200.0 | Wheel scroll | Scroll up/down trackpad points per tick |
| `scroll_horizontal_points_per_tick` | `50` | float 10.0..200.0 | Wheel scroll | Scroll left/right trackpad points per tick |
| `invert_vertical_scroll` | `false` | bool | Wheel scroll | Flip scroll up / scroll down |
| `invert_horizontal_scroll` | `false` | bool | Wheel scroll | Flip scroll left / scroll right |

### Motion tab (7 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `manga_drag_pan_speed` | `1` | float 0.1..20.0 | Long Strip pan | Drag pan speed |
| `manga_wheel_impulse_per_step` | `2400` | float 50.0..20000.0 | Long Strip wheel | Wheel impulse per step (px/s) |
| `manga_wheel_decay_rate` | `11` | float 0.5..40.0 | Long Strip wheel | Wheel decay rate (1/s) |
| `manga_wheel_max_velocity` | `9000` | float 200.0..30000.0 | Long Strip wheel | Wheel max velocity (px/s) |
| `manga_wheel_edge_spring_hz` | `4.5` | float 0.5..20.0 | Long Strip wheel | Wheel edge spring (Hz) |
| `manga_inertial_friction` | `0.33` | float 0.01..0.5 | Long Strip wheel | Inertial friction |
| `manga_arrow_scroll_speed` | `140` | float 1.0..5000.0 | Long Strip pan | Arrow scroll speed (px) |

### Autoscroll tab (12 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `manga_autoscroll_dead_zone_px` | `14` | float 0.0..400.0 | Autoscroll speed | Dead zone (px) |
| `manga_autoscroll_base_speed_multiplier` | `5` | float 0.05..20.0 | Autoscroll speed | Base speed multiplier |
| `manga_autoscroll_min_speed_multiplier` | `0.6` | float 0.0..20.0 | Autoscroll speed | Min speed multiplier |
| `manga_autoscroll_max_speed_multiplier` | `14` | float 0.05..100.0 | Autoscroll speed | Max speed multiplier |
| `manga_autoscroll_curve_power` | `2` | float 0.5..6.0 | Autoscroll speed | Curve power |
| `manga_autoscroll_min_speed_px_per_sec` | `80` | float 0.0..20000.0 | Autoscroll speed | Min speed (px/s) |
| `manga_autoscroll_max_speed_px_per_sec` | `14000` | float 1.0..50000.0 | Autoscroll speed | Max speed (px/s) |
| `manga_autoscroll_horizontal_speed_multiplier` | `1` | float 0.05..10.0 | Autoscroll speed | Horizontal speed multiplier |
| `manga_autoscroll_vertical_speed_multiplier` | `1` | float 0.05..10.0 | Autoscroll speed | Vertical speed multiplier |
| `manga_autoscroll_circle_fill_alpha` | `50` | int 0..255 | Autoscroll visuals | Circle fill opacity |
| `manga_autoscroll_arrow_rgb` | `140, 190, 255` | RGB `r, g, b` | Autoscroll visuals | Arrow color |
| `manga_autoscroll_arrow_alpha` | `50` | int 0..255 | Autoscroll visuals | Arrow opacity |

### Window tab (11 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `resize_border_size` | `6` | float 2.0..20.0 | Floating mode | Resize border size (px) |
| `startup_window_mode` | `floating` | enum: `floating` / `fullscreen` | Startup | **RESTART** — Startup window mode |
| `single_instance` | `true` | bool | Startup | **RESTART** — Single instance |
| `window_title_show_full_path` | `auto` | enum: `auto` / `true` / `false` | Title bar | Show full path in window title |
| `fullscreen_mode` | `borderless` | enum: `borderless` / `windowed` | Fullscreen | Fullscreen mode |
| `fullscreen_reset_fit_on_mode_switch` | `true` | bool | Fullscreen | Reset fit on mode switch |
| `manga_long_strip_reset_fit_on_fullscreen_exit` | `true` | bool | Fullscreen | Reset Long Strip fit on fullscreen exit |
| `fullscreen_remember_view_state_in_ram` | `true` | bool | Fullscreen | Remember fullscreen view state in RAM |
| `fullscreen_native_window_transition` | `true` | bool | Fullscreen | Native window transition |
| `maximize_to_borderless_fullscreen` | `true` | bool | Fullscreen | Maximize to borderless fullscreen |
| `floating_mode_remember_position` | `true` | bool | Floating mode | Remember floating window position |

### Files tab (3 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `confirm_delete_to_recycle_bin` | `true` | bool | Deletion | Confirm delete to Recycle Bin |
| `auto_unmark_after_paste` | `true` | bool | Marking | Auto-unmark after paste |
| `copy_path_separator` | `forward_slash` | enum: `forward_slash` / `native` | Clipboard | Copy Path separator |

### Image tab (8 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `metadata_exif` | `true` | bool | Apply Metadata | EXIF |
| `metadata_iptc` | `false` | bool | Apply Metadata | IPTC |
| `metadata_xmp` | `false` | bool | Apply Metadata | XMP |
| `metadata_xmp_orientation` | `false` | bool | Apply Metadata | Orientation |
| `metadata_xmp_adjustments` | `false` | bool | Apply Metadata | Adjustments |
| `metadata_c2pa` | `false` | bool | Apply Metadata | C2PA |
| `metadata_icc` | `false` | bool | Apply Metadata | ICC Color Profiles |
| `metadata_makernotes` | `false` | bool | Apply Metadata | MakerNotes |

### Video tab (23 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `muted_by_default` | `remember` | enum: `true` / `false` / `remember` | Defaults | Muted by default |
| `default_volume` | `remember` | enum: `remember` / `number` | Defaults | Default volume |
| `loop` | `true` | bool | Defaults | Loop playback |
| `seek_policy` | `adaptive` | enum: `adaptive` / `accurate` / `keyframe` | Seeking | Seek policy |
| `prefer_hardware_decode` | `true` | bool | Decoding | Prefer hardware decode |
| `disable_hardware_decode` | `false` | bool | Decoding | Disable hardware decode |
| `videos_only_navigation` | `true` | bool | Navigation | Videos-only navigation |
| `priority_previous_file_binding` | `pageup` | binding | Priority bindings | Priority previous file binding |
| `priority_next_file_binding` | `pagedown` | binding | Priority bindings | Priority next file binding |
| `priority_play_pause_binding` | `space` | binding | Priority bindings | Priority play/pause binding |
| `video_alpha_opaque_fallback` | `true` | bool | Decoding | Opaque fallback for alpha video |
| `subtitle_font_family` | `default` | enum: `default` / `sans_serif` / `clean_sans` / `wide_sans` / `serif` / `monospace` | Subtitles | Font family |
| `subtitle_font_size_percent` | `100` | int 50..250 | Subtitles | Font size |
| `subtitle_text_color` | `255, 255, 255` | RGB `r, g, b` | Subtitles | Text color |
| `subtitle_text_opacity` | `100` | int 10..100 | Subtitles | Text opacity |
| `subtitle_bold` | `false` | bool | Subtitles | Bold |
| `subtitle_italic` | `false` | bool | Subtitles | Italic |
| `subtitle_underline` | `false` | bool | Subtitles | Underline |
| `subtitle_text_edge` | `none` | enum: `none` / `shadow` / `outline` | Subtitles | Text edge |
| `subtitle_bg_color` | `0, 0, 0` | RGB `r, g, b` | Subtitles | Background color |
| `subtitle_bg_opacity` | `71` | int 0..100 | Subtitles | Background opacity |
| `subtitle_bottom_margin_percent` | `3` | int 0..20 | Subtitles | Bottom margin |
| `subtitle_exact_ass` | `true` | bool | Subtitles | Exact .ASS rendering |

### Performance tab (22 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `vsync` | `true` | bool | Hardware | **RESTART** — VSync |
| `metadata_cache_max_size_mb` | `1024` | int 0..1048576 | Caches | **RESTART** — Metadata cache max size (MiB) |
| `masonry_metadata_ram_cache_limit_mb` | `2048` | int 1..1048576 | Caches | Metadata RAM cache limit (MiB) |
| `manga_virtualization_backend` | `rtree` | enum: `auto` / `linear` / `rtree` | Long Strip | Virtualization backend |
| `show_fps` | `false` | bool | Overlay | Show FPS overlay |
| `show_fps_update_interval_ms` | `500` | int 50..10000 | Overlay | FPS overlay refresh interval (ms) |
| `use_hardware_acceleration` | `true` | bool | Hardware | Use hardware acceleration |
| `enable_d3d12` | `true` | bool | Hardware | Enable D3D12 |
| `max_decode_megapixels` | `256` | int 8..1024 (slider-only; hard_min 1) | Decode limits | Max image decode size (MP) |
| `large_decode_threshold_megapixels` | `16` | int 8..256 (slider-only; hard_min 1) | Decode limits | Large decode threshold (MP) |
| `parallel_large_decodes` | `1` | int 1..2 | Decode limits | Concurrent large decodes |
| `decode_memory_guard` | `true` | bool | Decode limits | Refuse decodes that do not fit in RAM |
| `downscale_filter` | `lanczos3` | enum: `nearest` / `triangle` / `catmullrom` / `gaussian` / `lanczos3` | Image scaling | Downscale filter |
| `gif_resize_filter` | `triangle` | enum: `nearest` / `triangle` / `catmullrom` / `gaussian` / `lanczos3` | Image scaling | GIF resize filter |
| `texture_filter_static` | `linear` | enum: `nearest` / `linear` | Texture filter | Static image texture filter |
| `texture_filter_animated` | `linear` | enum: `nearest` / `linear` | Texture filter | Animated image texture filter |
| `texture_filter_video` | `linear` | enum: `nearest` / `linear` | Texture filter | Video texture filter |
| `manga_mipmap_static` | `true` | bool | Mipmaps | Mipmaps for static images |
| `manga_mipmap_video_thumbnails` | `true` | bool | Mipmaps | Mipmaps for video thumbnails |
| `manga_mipmap_min_side` | `128` | int 1..4096 | Mipmaps | Mipmap min side (px) |
| `texture_cache_vram_limit_mb` | `1024` | int 64..8192 | Caches | Texture cache VRAM limit (MiB) |
| `anim_hover_delay_ms` | `0` | int 0..2000 | Animation | Animated hover delay (ms) |

### Shortcuts tab (84 keys)

| Key | Default | Type / range | Group | Meaning |
| --- | --- | --- | --- | --- |
| `toggle_fullscreen` | `f, f11, f12, enter` | binding list | General | Toggle fullscreen |
| `exit` | `ctrl+w, escape` | binding list | General | Exit |
| `pan` | `mouse_left` | binding list | Floating + Fullscreen | Pan (drag) |
| `pan_up` | `ctrl+scroll_up` | binding list | Floating + Fullscreen | Pan up |
| `pan_down` | `ctrl+scroll_down` | binding list | Floating + Fullscreen | Pan down |
| `pan_left` | `shift+scroll_down` | binding list | Floating + Fullscreen | Pan left |
| `pan_right` | `shift+scroll_up` | binding list | Floating + Fullscreen | Pan right |
| `select_area` | `mouse_right` | binding list | Floating + Fullscreen | Edge navigation |
| `goto_file` | `mouse_right` | binding list | Floating + Fullscreen | Go to file |
| `freehand_autoscroll` | `mouse_middle` | binding list | Floating + Fullscreen | Freehand autoscroll |
| `mark_file` | `space` | key | Floating + Fullscreen | Mark file |
| `toggle_mark_file` | `ctrl` | modifier | Floating + Fullscreen | Toggle mark file modifier |
| `next_image` | `arrowright, pagedown, mouse5` | binding list | Floating + Fullscreen | Next file |
| `previous_image` | `arrowleft, pageup, mouse4` | binding list | Floating + Fullscreen | Previous file |
| `rotate_clockwise` | `arrowup` | binding list | Floating + Fullscreen | Rotate clockwise |
| `rotate_counterclockwise` | `arrowdown` | binding list | Floating + Fullscreen | Rotate counterclockwise |
| `precise_rotation_clockwise` | `ctrl+arrowup` | binding list | Floating + Fullscreen | Precise rotate clockwise |
| `precise_rotation_counterclockwise` | `ctrl+arrowdown` | binding list | Floating + Fullscreen | Precise rotate counterclockwise |
| `flip_vertically` | `ctrl+arrowleft` | binding list | Floating + Fullscreen | Flip vertically |
| `flip_horizontally` | `ctrl+arrowright` | binding list | Floating + Fullscreen | Flip horizontally |
| `zoom_in` | `scroll_up` | binding list | Floating + Fullscreen | Zoom in |
| `zoom_out` | `scroll_down` | binding list | Floating + Fullscreen | Zoom out |
| `manga_pan` | `mouse_left` | binding list | Long Strip | Pan (drag) |
| `manga_goto_file` | `mouse_right` | binding list | Long Strip | Go to file |
| `manga_freehand_autoscroll` | `mouse_middle` | binding list | Long Strip | Freehand autoscroll |
| `manga_mark_file` | `space` | key | Long Strip | Mark file |
| `manga_toggle_mark_file` | `ctrl` | modifier | Long Strip | Toggle mark file modifier |
| `manga_scroll_up` | `scroll_up` | binding list | Long Strip | Scroll up |
| `manga_scroll_down` | `scroll_down` | binding list | Long Strip | Scroll down |
| `manga_pan_up` | `arrowup` | binding list | Long Strip | Pan up |
| `manga_pan_down` | `arrowdown` | binding list | Long Strip | Pan down |
| `manga_pan_left` | `shift+scroll_down` | binding list | Long Strip | Pan left |
| `manga_pan_right` | `shift+scroll_up` | binding list | Long Strip | Pan right |
| `manga_next_image_fit` | `arrowright` | binding list | Long Strip | Next fit page |
| `manga_previous_image_fit` | `arrowleft` | binding list | Long Strip | Previous fit page |
| `manga_next_image` | `pagedown, mouse5` | binding list | Long Strip | Next file |
| `manga_previous_image` | `pageup, mouse4` | binding list | Long Strip | Previous file |
| `manga_zoom_in` | `ctrl+scroll_up` | binding list | Long Strip | Zoom in |
| `manga_zoom_out` | `ctrl+scroll_down` | binding list | Long Strip | Zoom out |
| `masonry_pan` | `mouse_left` | binding list | Masonry | Pan (drag) |
| `masonry_goto_file` | `mouse_right` | binding list | Masonry | Go to file |
| `masonry_freehand_autoscroll` | `mouse_middle` | binding list | Masonry | Freehand autoscroll |
| `masonry_mark_file` | `space` | key | Masonry | Mark file |
| `masonry_toggle_mark_file` | `ctrl` | modifier | Masonry | Toggle mark file modifier |
| `masonry_scroll_up` | `scroll_up` | binding list | Masonry | Scroll up |
| `masonry_scroll_down` | `scroll_down` | binding list | Masonry | Scroll down |
| `masonry_pan_up` | `arrowup` | binding list | Masonry | Pan up |
| `masonry_pan_down` | `arrowdown` | binding list | Masonry | Pan down |
| `masonry_pan_left` | `shift+scroll_down` | binding list | Masonry | Pan left |
| `masonry_pan_right` | `shift+scroll_up` | binding list | Masonry | Pan right |
| `masonry_pan_up_2` | `arrowleft` | binding list | Masonry | Fast pan up |
| `masonry_pan_down_2` | `arrowright` | binding list | Masonry | Fast pan down |
| `masonry_pan_up_3` | `pageup, mouse4` | binding list | Masonry | Faster pan up |
| `masonry_pan_down_3` | `pagedown, mouse5` | binding list | Masonry | Faster pan down |
| `masonry_zoom_in` | `ctrl+scroll_up` | binding list | Masonry | Zoom in |
| `masonry_zoom_out` | `ctrl+scroll_down` | binding list | Masonry | Zoom out |
| `video_play_pause` | `space` | binding list | Video | Video play/pause |
| `video_mute` | `m` | binding list | Video | Video mute |
| `reset_zoom` | `mouse_left_double` | binding list | Floating + Fullscreen | Reset zoom |
| `manga_reset_zoom` | `mouse_left_double` | binding list | Long Strip | Reset zoom |
| `masonry_reset_zoom` | `mouse_left_double` | binding list | Masonry | Reset zoom |
| `first_image` | `home` | binding list | General | Jump to first file |
| `last_image` | `end` | binding list | General | Jump to last file |
| `undo_file_action` | `ctrl+z` | binding list | General | Undo file action |
| `redo_file_action` | `ctrl+y` | binding list | General | Redo file action |
| `stash_navigate_left` | `arrowleft` | binding list | Stash | Navigate left |
| `stash_navigate_right` | `arrowright` | binding list | Stash | Navigate right |
| `stash_navigate_up` | `arrowup` | binding list | Stash | Navigate up |
| `stash_navigate_down` | `arrowdown` | binding list | Stash | Navigate down |
| `stash_page_up` | `pageup` | binding list | Stash | Page up |
| `stash_page_down` | `pagedown` | binding list | Stash | Page down |
| `stash_first` | `home` | binding list | Stash | Jump to first |
| `stash_last` | `end` | binding list | Stash | Jump to last |
| `stash_open` | `enter` | binding list | Stash | Open selected item |
| `stash_remove` | `delete` | binding list | Stash | Remove from stash |
| `stash_delete_files` | `shift+delete` | binding list | Stash | Delete files |
| `stash_select_all` | `ctrl+a` | binding list | Stash | Select all |
| `stash_clear_selection` | `ctrl+shift+a` | binding list | Stash | Clear selection |
| `stash_copy` | `ctrl+c` | binding list | Stash | Copy |
| `stash_cut` | `ctrl+x` | binding list | Stash | Cut |
| `marked_file_copy` | `ctrl+c` | binding list | Marked files | Copy marked files |
| `marked_file_cut` | `ctrl+x` | binding list | Marked files | Cut marked files |
| `marked_file_paste` | `ctrl+v` | binding list | Marked files | Paste marked files |
| `marked_file_delete` | `delete` | binding list | Marked files | Delete marked files |
**Sync rule:** every key above comes from `src/settings_registry/table.rs` + `src/settings_registry/accessors.rs`, with its default in `src/config/defaults.rs`, its template line in `assets/presets/default.ini` (the byte-identical invariant, §8) and its user-facing documentation in `docs/configuration.md`. When a key, default, range, label or enum value changes, update all of them plus the matching `ARCHITECTURE.md` section and this table in the same change.
