# Architecture

`rust-image-viewer` is a single-window Windows media viewer built around one synchronous `egui`
UI thread plus several bounded background pipelines. The codebase is optimized for one job: open
media fast, move to the neighbouring file fast, and keep dense fullscreen layouts responsive when
a folder holds thousands of mixed images and videos.

This document is written as a **gateway for an AI agent or a new contributor**: it says where the
code for a given behaviour actually lives, in the order a question is normally asked (what is this,
where is it, why is it built that way). Read §2 for the map, §3–§5 for the request lifetime, and
jump to the chapter whose subject matches the change you were asked to make.

Documented against **0.5.6** (APNG playback, GIF streaming with a 1 GiB full-decode budget, worker-prepared strip animations with parked-frame resume and a live Solo handoff, and byte-budget metadata-cache eviction are new since 0.5.5; image metadata, camera RAW and the subtitle overhaul came with 0.5.5; the `wgpu`/DX12 renderer and
GPU shaders came with 0.5.0. The previous revision of this file covered 0.4.8, and 0.4.1-rc.5
before it).

---

## 1. Design goals and non-goals

### Core goals

- Very fast single-file open.
- Very fast previous/next navigation in the same folder.
- Smooth fullscreen Long Strip and Masonry browsing.
- Low idle CPU, bounded RAM and VRAM growth.
- One shared resize/downscale boundary for static images, animated frames, manga pages and video
  thumbnails.
- Native-feeling Windows maximize, restore, fullscreen and single-instance behaviour.

### Non-goals

- Digital asset management.
- Library indexing across many folders.
- Editing workflows.
- Deep metadata authoring.
- Multiple simultaneous live video tiles playing at once.

The bias is "what makes the next visible frame appear now", not feature breadth. Any change that
adds work to the UI thread's frame path is suspect; the frame path is described in §4.

---

## 2. Codebase map

### 2.1 Top-level shape

```
src/
  main.rs                 crate wiring only: `mod` declarations, global allocator, re-exports
  prelude.rs              every crate-root `use`, re-exported as `pub(crate)` (each module does
                          `use crate::prelude::*;` instead of repeating the list)
  app/                    the application itself — see §2.3
  config/                 configuration: INI alias table, Config struct, defaults, presets
  image_loader/           static image + GIF + animated WebP + APNG decode, directory enumeration
  image_metadata/         image metadata probing and visual application (EXIF/IPTC/XMP/C2PA/ICC/MakerNotes)
  manga_loader/           Long Strip / Masonry background pipeline
  metadata_cache/         persistent redb dimension cache + its writer thread
  settings_registry/      declarative setting table + generic get/set + preset files
  video_player/           GStreamer pipeline, decoder ranks, alpha handling, zero-copy frames
  wgpu_shaders/           WGSL GPU scaling, NV12 YUV->RGB shader, D3D12/D3D11 zero-copy renderer
  app_dirs.rs  async_runtime.rs  cache_key.rs  diag.rs  first_frame.rs
  folder_travel_cache.rs  image_resize.rs  manga_spatial.rs  media_index.rs  perf_metrics.rs
  probe_gpu.rs  probe_video.rs  single_instance.rs  texture_upload.rs  updater.rs
  video_thumbnail.rs  viewer_mode.rs  window_geometry.rs  windows_env.rs  windows_zoom_stage.rs
  work_queue.rs
```

`main.rs` is 75 lines: `mod app; mod prelude;` plus the module list and `#[global_allocator]`.
`main()` itself lives in [`src/app/bootstrap.rs`](src/app/bootstrap.rs).

Rule of thumb when adding code: **new behaviour goes into the innermost module whose name
already covers it.** Only a genuinely new subsystem earns a new top-level file, and it must be
declared in `src/main.rs` *and* re-exported from `src/prelude.rs` if the app reads it from more
than one file.

### 2.2 Single-file subsystems (what each owns)

| Path | Responsibility | Why it matters |
| --- | --- | --- |
| `src/main.rs` | Module list, `GLOBAL_ALLOCATOR`, crate-root re-exports | Touched only to declare a new top-level module |
| `src/prelude.rs` | All crate-root imports, re-exported `pub(crate)` | One line of `use crate::prelude::*;` gives a module the whole dependency set |
| `src/app_dirs.rs` | `%APPDATA%` / `%LOCALAPPDATA%` app dirs via `directories::BaseDirs`; a test build resolves to a per-process temp sandbox instead | Single source of persistence paths, and a `cargo test` run can never rewrite the live profile |
| `src/async_runtime.rs` | Shared Tokio runtime, `spawn_blocking_or_thread` with OS-thread fallback | Standard background execution; never blocks the UI thread |
| `src/cache_key.rs` | Path → cache-key identity, with `KeyScope::{Bare, TextureSide, TravelLayout}` | One spelling of cache identity across RAM and redb tiers |
| `src/first_frame.rs` | `FirstFrame`: RGBA payload of a video's first frame | Shared by video thumbnails and the decoded-image cache |
| `src/folder_travel_cache.rs` | redb store of per-folder scroll positions for strip/masonry | Returning to a folder restores where you were |
| `src/image_resize.rs` | `resize_rgba` / `downscale_rgba_if_needed` over `fast_image_resize`, `image` fallback | The one CPU resampling boundary before texture upload |
| `src/manga_spatial.rs` | `rstar::RTree` wrapper (`SpatialRect`, `query_indices`, `query_vertical_band`) | Keeps visibility queries from going linear in huge folders |
| `src/media_index.rs` | `MediaDirectoryIndex`: LRU of scanned directories (64 by default) | Removes a directory rescan per next/previous step |
| `src/metadata_cache/` | Persistent dimensions/type/animation cache (redb + writer thread) | Warm opens without touching the file |
| `src/image_metadata/` | Gated metadata pipeline: chunk extraction, per-standard parsers, orientation/XMP/ICC application to pixels | What `MetadataOptions` reads and what the View Metadata window shows |
| `src/perf_metrics.rs` | `Metric`, `PerfMetrics`: `hdrhistogram` windows, p95 and counters | Feeds the FPS/metrics overlay |
| `src/probe_gpu.rs` | `--probe-gpu` / `--probe-gpu-play` headless GPU probes | Names the step that takes the device down, and what a video costs in VRAM |
| `src/probe_video.rs` | `--probe-video` headless decode probe | Diagnoses a decoder stack without a GUI |
| `src/single_instance.rs` | Named mutex + namespaced socket handoff (Windows) | A second launch reuses the open window |
| `src/texture_upload.rs` | `UploadKind`, `UploadPolicy`, `upload`, mipmap gate, size ceiling | The only place textures are created/updated |
| `src/updater.rs` | Release check against `releases/latest/download/version.txt`, variant-aware installer download and launch | The network half of auto-update; all four installer names come from here |
| `src/video_thumbnail.rs` | First-frame extraction without a live player; dimension probes | Preview and layout data for video tiles |
| `src/viewer_mode.rs` | `Mode`, `ModeState`, `ModeEvent`, `MangaLayoutMode`, titlebar latches | Decisions only — effects stay in `app/` |
| `src/wgpu_shaders/` | `scaling` (WGSL Catmull-Rom/Lanczos/nearest scaling + rotation/flip), `nv12_video` (planar Y/UV → RGB), `d3d_video` (imported D3D12/D3D11 shared textures) | The GPU half of the frame: what `egui-wgpu` could not do alone |
| `src/work_queue.rs` | `WorkQueue`: a shared, re-keyable, droppable priority queue (`(priority, seq)` order, coalesced wakes) | Lets the UI reorder background work up to the instant a worker pops it |
| `src/window_geometry.rs` | Physical-pixel display/work-area geometry, clamping, DPI transitions | Windows never become unreachable (including fully off the left/top edge) |
| `src/windows_env.rs` | Win32 glue: registry PATH refresh, covered transitions (opaque ghost, DWM cloak, reveal tracker), native maximize/restore and move loop, final-rect DPI placement, Win+arrow chord redirection and settled rectangles, scale-change subclass, icon install, taskbar identity, native frame theme (`set_window_dark_titlebar`), `main_hwnd` primary-mouse capture, synchronous cursor resync | Native window behaviour |
| `src/windows_zoom_stage.rs` | `ZoomStageWindow`: reusable `WS_EX_LAYERED` window + capacity-bucketed DIB, `UpdateLayeredWindow` commits, wheel/interrupt/mouse queues, `dwm_flush` and composition-refresh pacing | The zero-flicker floating zoom stage |
| `src/diag.rs` | Opt-in `env.local` forensics: stage timings, counters, hang watchdog, panic hook | The only way to see a real freeze after the fact |
| `assets/config.ini` | Legacy `config.ini` reference and migration template (migrated into `presets/user.ini` or `presets/legacy*.ini`) | Lists legacy spellings; registry keys in it are read through `INI_ALIASES` |
| `build.rs` | Build-commit/legacy-CPU stamping, icon embedding, delay-loaded GStreamer DLLs | Smaller image-only startup |
| `build-installers.ps1` | AVX2 + legacy `-legacy` x86-64-v2 installers | Two binaries per release |
| `packaging/nsis/installer.nsi` | NSIS template with legacy WiX/MSI migration | Upgrade safety across generations |
| `.github/workflows/*.yml` | Tag-gated release + a test copy of the deploy guards | Releases stay reproducible |

### 2.3 `src/app/` — the application module

`app/mod.rs` holds the `ImageViewer` struct (442 fields), the `impl ImageViewer` header, all of
its associated constants (91 of them), and `Default`/`Drop`. Every method of `ImageViewer` lives
in a child module as its own `impl ImageViewer` block, and `app/mod.rs` re-exports each child, so
a method is callable from anywhere in `app/` regardless of which file defines it.

The struct stays in `mod.rs` for a concrete reason: its fields are `pub(crate)` but the *type*
must remain private to `app`, so no module outside `app/` can construct or inspect a viewer.
Children reach the fields through `use crate::app::*;`.

```
src/app/
  mod.rs                  ImageViewer struct + consts + Default + Drop + child wiring
  bootstrap.rs            main(): diagnostics, single instance, pre-window sizing, run_native
  app_loop.rs             impl eframe::App: logic(), ui() and clear_color()
  state.rs                owned state types (menus, modals, layouts, snapshots)
  cache_state.rs          decoded-image / texture cache entries and byte limits
  core_state.rs           small cross-cutting queries (list signature, exit locks)
  exit.rs                 fast-exit path
  decode.rs               decoder preferences, upload policy inputs, init_viewer
  floating_zoom.rs        floating scroll-zoom maths, drag/click handoff types, 32.32 bilinear resampler
  history.rs              undo/redo of file mutations (recycle bin, rename, stash)
  paths.rs                file stamps and the Windows Ctrl+V probe
  platform.rs             Windows-only: CJK fonts, reveal-in-explorer, default app, shell "Open with"
  workers.rs              background coordinators (media load, solo probe, thumbnails)
  navigation.rs           solo next/prev/first/last
  runtime_diag.rs         tracing subscriber init + panic report hook
  theme.rs                light/dark palettes + widget painters
  update.rs               update chip, periodic check, download/install dialog
  device_loss.rs          wgpu device-lost/OOM hook, DXGI removal reason, `device-loss.log`
  tests.rs                unit tests for the state machines
```

| Sub-module | Files | Owns |
| --- | --- | --- |
| `ui/` | 19 | palette-driven widgets, overlays, icons, title bar, pointer/autohide, the solo draw, zoom math, floating resize, chrome text selection + Copy menus |
| `input/` | 6 | `draw_controls` (the whole top/bottom chrome), `handle_input`, action dispatch, binding evaluation, priority shortcuts, physical numpad state |
| `folder/` | 7 | media list mutation, folder placeholder cards, breadcrumbs, back/forward history, scan polling, async folder-jump loading card |
| `files/` | 9 | mark selection, file action menu, rename, clipboard/cut/copy/paste/delete, context menu, file-size probes, global file shortcuts |
| `media/` | 8 | `load_media_internal`, async solo image/video loads, media swap placeholders, displayed-size maths, animated (GIF/WebP/APNG) controls |
| `solo/` | 4 | solo texture cache, LOD target sides, neighbour probing, neighbour preloading |
| `video/` | 10 | playback availability state, track popups, video navigation, vector icons, resume positions, seek gesture, seekbar, first-frame extraction |
| `manga/` | 41 | everything Long Strip and Masonry: layouts, uploads, demand accounting, preload, drawing, video tiles, scroll physics, playback safety gate |
| `masonry/` | 2 | authoritative dimension bookkeeping + folder metadata snapshots |
| `window/` | 12 | layout application, display lookup, window rects, fullscreen transitions, dragging, autosize, title text, startup visibility, monitor queries, the floating zoom stage driver |
| `settings/` | 9 | settings window values/actions/widgets/rows/presets/tabs/modal |
| `stash/` | 10 | the Stash window: gallery, selection/rubber band, chips + context menu, keyboard navigation, hover video preview, details column, on-disk stash (`stash.tsv`) |
| `dialogs/` | 7 | delete/rename modals, undo/redo confirmation, modal thumbnails and preview |
| `help/` | 3 | shortcut help labels and the Help tab |
| `diagnostics/` | 3 | FPS sampling, per-frame diag stats (the overlay itself is in `ui/`) |
| `fullscreen/` | 4 | per-image view memory, rotation/flip state, Long Strip reset |

**Where do I look for X?** Query the `//!` header of the file: each one is a one-line ownership
statement, and the `manga_loader/`, `settings_registry/`, `video_player/`, `image_loader/`,
`config/` and `metadata_cache/` `mod.rs` files open with a concern → child table.

Quick index of the hot entry points:

| Question | Location |
| --- | --- |
| What runs each frame, in what order? | `src/app/app_loop.rs` (`impl eframe::App::{logic, ui}`) |
| Where does a file get opened? | `src/app/media/load.rs` (`load_media`, `load_media_internal`) |
| Where is next/prev decided? | `src/app/navigation.rs` |
| Where is the solo texture uploaded? | `src/app/ui/texture.rs` (`update_texture`) |
| Where is the solo image painted? | `src/app/ui/draw_image.rs` |
| Where does floating scroll zoom live? | `src/app/floating_zoom.rs` (maths), `src/app/window/floating_zoom_driver.rs` (per-frame driver), `src/windows_zoom_stage.rs` (layered Win32 window) |
| Where is the whole strip/masonry frame painted? | `src/app/manga/draw_item.rs` — `draw_manga_mode` and the per-tile `draw_manga_item` |
| Where does a manga tile get decoded? | `src/manga_loader/decode.rs` + `.../coordinator.rs` |
| Where is what-to-load-next decided? | `src/manga_loader/demand.rs` + `src/app/manga/demand.rs` |
| Where are keyboard shortcuts mapped? | `src/app/input/bindings.rs`, `src/app/input/actions.rs`, `src/app/input/shortcuts.rs` |
| Where is the settings window drawn? | `src/app/settings/tabs.rs` (`draw_settings_modal`) |
| Where is a new release found and installed? | `src/updater.rs` (version check, installer download/run), `src/app/update.rs` (chip + dialog) |
| Where does the GPU draw an image or a video frame? | `src/wgpu_shaders/scaling.rs` (`paint_scaled_image`), `.../nv12_video.rs`, `.../d3d_video.rs` |
| Where is a wgpu device loss handled? | `src/app/device_loss.rs` (`install`, `handle_gpu_device_loss`) |
| Where is the Stash dialog drawn? | `src/app/stash/draw.rs` (`draw_stash_modal`) |
| Where is a setting declared? | `src/settings_registry/table.rs` (one entry in `SETTINGS`) |
| Where is the video pipeline built? | `src/video_player/player_init.rs` + `src/video_player/create.rs` |
| Where is a video frame scaled? | `src/video_player/player_frames.rs` + `src/texture_upload.rs` |
| Where is a window moved/resized? | `src/app/window/*`, `src/window_geometry.rs`, `src/windows_env.rs` |
| Where is the metadata cache written? | `src/metadata_cache/writer.rs` |
| Where is a decode-size limit enforced? | `src/image_loader/budget.rs`, `src/image_loader/large_decode.rs`, `src/image_loader/memory_budget.rs`, `src/texture_upload.rs` |

Three structural notes:

- Multi-item fullscreen browsing is called "manga mode" in the code. It has two layouts:
  `LongStrip` and `Masonry` (plus `Gallery`, a grid variant that shares the masonry layout
  maths but keeps the 2–100 items-per-row range every grid layout uses).
- Windows packaging is NSIS-first; WiX-era installs are migration targets only.
- All third-party material lives under `LICENSES/`: the generated manifest at
  `LICENSES/THIRD-PARTY.md`, the SPDX texts beside it, dependency NOTICE files in
  `LICENSES/notices/`, and texts nothing in the dependency tree references (the bundled
  GStreamer runtime's LGPL) in `LICENSES/extra/`. The manifest's links are relative to its own
  folder, so the whole directory travels as one unit into the installer. `extra/` is a
  subfolder because `cargo tribute` prunes a flat file in `LICENSES/` named after an SPDX id
  the tree does not use.

---

## 3. Startup to first paint

### 3.1 Process entry (`src/app/bootstrap.rs::main`)

In order:

1. `--probe-video` short-circuit: `probe_video::requested_paths`, set `RIV_DIAG=1`,
   `install_panic_report_hook()`, `diag::init()`, `probe_video::run(paths)`, `exit(code)`.
   Deliberately *not* `mark_ui_thread()` — the probe blocks on purpose.
   `--probe-gpu` / `--probe-gpu-play` short-circuit the same way (`probe_gpu::requested`,
   `probe_gpu::run`), with a wgpu device held open for the duration.
2. `init_runtime_diagnostics()` (tracing filter from `RIV_LOG` / `RUST_LOG`, `RIV_PUFFIN`).
3. `install_panic_report_hook()` — the panic report goes to `%TEMP%\rust-image-viewer\panic.log`.
4. Windows only: `windows_env::refresh_process_path_from_registry()`, so a launch from an
   environment with a sanitized `PATH` still finds GStreamer.
5. `diag::init()` (chained after the panic hook on purpose), `video_player::mark_ui_thread()`,
   `async_runtime::init_runtime()`.
6. `Config::load()`, then `configure_metadata_cache_size_limit(...)` and
   `set_metadata_cache_enabled(false)` — the cache is turned on only after startup I/O.
7. Single instance (Windows): `FileReceiver::new()` + `single_instance::try_acquire_lock`.
   `Primary` keeps the receiver, `Secondary` returns `Ok(())` immediately, `Disabled` continues
   without it.
8. Pre-window sizing (§3.2), `NativeOptions` (§3.3), `eframe::run_native` with
   `ImageViewer::new` (§3.4).

### 3.2 Pre-window sizing

Sizing happens *before* `run_native` to avoid a flash of a default-sized window.

- **No file**: `startup_window_for_no_file` → centered 500×500, visible immediately, so drag and
  drop can still start a session.
- **Image**: probe header dimensions synchronously (bypassing `metadata_cache`), size to 100%
  display or fit-to-screen, center, and start **DWM-cloaked** (`start_visible = false`) until the
  decoded image has an uploaded texture and settled layout (`startup_ready_to_show`, with a 2 s
  safety fallback); `show_window_if_ready` then places it synchronously at the decoded image's
  real size.
- **Video**: start **DWM-cloaked** but on-screen at a centered 800×600 (`startup_window_for_video`,
  `start_visible = !gstreamer_available`); real placement waits for dimensions or first-frame
  readiness (`ImageViewer::show_window_if_ready`). The window is not parked at
  `(-10000, -10000)`, so OS and egui rect bookkeeping stay valid. `init_viewer` cloaks the HWND
  (`windows_env::set_window_cloaked`, `DWMWA_CLOAK`) before frame 1, because eframe calls
  `set_visible(true)` unconditionally after frame 1. Startup then places the window with a
  synchronous `windows_env::set_window_rect` after `windows_env::clear_posted_window_rect`, so an
  async `WM_PLACE_RECT` queued earlier cannot overwrite the startup rectangle.
- **Reveal**: `show_window_if_ready` returns true on the exact frame it sets
  `startup_window_shown`, and arms `StartupRevealState`. Every later frame records
  `note_startup_reveal_frame_painted_live`: the live physical client size is compared against the
  target physical rectangle (2 px) when one is known, falling back to egui's content rect in
  points (`STARTUP_REVEAL_SIZE_TOLERANCE_PT = 2.0`); `maybe_uncloak_startup_window` runs at the
  top of the frame *after* one at the target size has swapped, falling back to
  `STARTUP_REVEAL_MAX_MISMATCHED_FRAMES = 3` painted frames or the
  `STARTUP_REVEAL_TIMEOUT = 150 ms` deadline so an OS-clamped size cannot leave it cloaked. A
  reopened parked viewer arms the same state against its target rectangle
  (`parked_reopen_reveal_state`, `StartupRevealState::for_physical_rect`).
  While cloaked, the cover, resize ghost, layout clamping, autohide and pointer logic all skip the
  window, and the repaint scheduler never parks: it forces `startup-uncloak` while cloaked and
  `startup-preroll` (16 ms) until `startup_window_shown`.
- **Unknown**: small centered error window.

All values are **logical points**, matching `ViewportBuilder`; physical pixels here oversize the
window on a scaled display and push the title-bar buttons off screen.

### 3.3 `NativeOptions`

`renderer: Wgpu` (`DX12` on Windows, `PRIMARY | GL` elsewhere), `wgpu_options` with
`SurfaceConfig::LOW_LATENCY` (present mode from `config.vsync`), a `native_adapter_selector` that
only considers adapters able to present to the window, and a `device_descriptor` requesting adapter
resolution limits (`max_texture_dimension_2d`). `multisampling: 0`, `depth_buffer: 0`,
`stencil_buffer: 0`, `with_decorations(false)`, `with_transparent(false)`, icon from
`build_app_icon()`, `with_visible(start_visible)`, min inner size 48×48, pre-computed inner size
and position, `with_drag_and_drop(true)`.

The app draws its own title bar, so there are no native decorations. MSAA/depth/stencil are
dropped because the frame is 2D UI plus a handful of media quads.

On Windows the instance descriptor asks for `Backends::DX12` alone (`Backends::from_env()`, so
`WGPU_BACKEND` still overrides). Enumerating Vulkan loads `vulkan-1.dll` and every installed ICD
and layer synchronously on the startup path, and every video path here is DX12 code — the
zero-copy D3D12 interop, the DXGI memory/removal diagnostics — while GStreamer decodes through
D3D12 anyway, so the enumeration could never win. The selector then ranks the DX12 adapters
hardware-discrete first, then any non-CPU device, then anything DX12, and only falls through to
a non-DX12 adapter if no DX12 adapter can present; the chosen adapter, backend and DX12-ness are
logged once as `[gpu]`.

`windows_env::claim_taskbar_identity()` runs in `bootstrap::main` *before* any window exists and
sets `SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID)`, the same id
`packaging/nsis/installer.nsi` stamps on its shortcuts (`ApplicationID::Set`), so the taskbar
groups a Start-Menu launch and a file-association launch under one button.

### 3.4 `ImageViewer::new` / `init_viewer` (`src/app/mod.rs`, `src/app/decode.rs`)

`init_viewer` stores the single-instance receiver and installs the wake callback, captures the
runtime `max_texture_dimension_2d` from `wgpu_render_state.device.limits()` (falling back to 8192
when the backend cannot report limits), and installs `app::device_loss::install`. The custom WGSL
pipeline sets (`scaling`, `nv12_video`, `d3d_video`) initialize on their first `prepare` instead
of before Frame 1, so image startup never pays for the video pipelines. `ImageViewer::new`
receives the `Config` `bootstrap::main` already loaded, so the active preset file is read once per launch
instead of twice. It then configures the `Dark` and `Light` visual sets and applies
`config.theme`, adjusts double-click timing, and issues the first `load_image` /
`load_media_internal`.

One `Visuals` per theme is installed up front by `theme::install_viewer_visuals`
(`set_visuals_of(Theme::Dark, ...)`, `set_visuals_of(Theme::Light, ...)`) so a live theme switch is a
`ctx.set_theme(...)` and not a restyle: dark keeps egui's neutral dark widget surfaces, light uses
the crisp popup/window palette. Neither theme carries the canvas background in
`window_fill`/`panel_fill`: egui's default frame for popups, menus, and tooltips (`Frame::popup`)
fills from `window_fill`, so copying `background_rgb` there leaked it into the hamburger menu,
breadcrumb popups, and tooltips in dark mode. The main viewer paints `background_color32()`
explicitly either way, so the picture keeps its own background colour in both themes.

### 3.5 Multi-monitor geometry

`src/window_geometry.rs` works in physical pixels and always asks the *window's own* display:

- Display detection uses the window centre, not its top-left, so a straddling window belongs to
  the display holding most of it.
- Fullscreen targets `rcMonitor`, maximize targets `rcWork` (keeps the taskbar).
- `clamp_into` keeps windows reachable on displays with negative coordinates: a window may overhang any edge of the work area, and it is only pulled back when it lies entirely outside it. Size never changes, so a partially off-screen window stays where the user put it.
- Dragging across displays with different scale factors latches to the cursor and converts via
  inverse scale ratios (`src/app/window/layout.rs::track_display_scale_change`).

---

## 4. The frame loop (`src/app/app_loop.rs`)

`impl eframe::App::ui` (plus `logic`, which also runs for a minimized or occluded root window) is the heartbeat. The order is
deliberate; it is biased toward "consume async results, upload what matters, then draw the correct
geometry once".

1. **Exit short-circuit.** Window close / confirmed exit / shortcut → `begin_fast_app_exit`
   (which DWM-cloaks and hides every top-level window this process's UI thread owns, then sets
   `should_exit`, before discarding media/textures, so no clear-color frames show before close); if
   `should_short_circuit_frame_for_exit`, send the close viewport commands and return.
   Before anything else, a lost `wgpu` device is checked first: `device_loss::device_lost()`
   closes the viewer instead of letting the first texture upload panic inside egui-wgpu (§10.8).
2. **Single-instance handoff** (`logic`, before the frame): a forwarded path is drained from the receiver, loaded, and the viewer is un-minimized and focused before it shows. eframe skips `ui` while the root viewport is minimized or occluded, so polling it in the frame missed every request sent to a minimized window.
3. **Poll async completions** (`note_stage("update")` region): directory scan,
   solo probe results, solo media load, folder placeholder preview scans and thumbnail loads,
   focused manga-video load (skipped while in strip), audio track switches, `poll_updates`
   (the release check and a finished installer), file-size probes, then
   `ensure_current_file_size_label`. A Gallery/Masonry folder jump's background scan is polled
   here too (`poll_pending_folder_navigation`): its result is applied only if the jump is still
   the current one, and a superseded request is dropped.
4. **Sync geometry**: monitor size, `self.screen_size = ctx.content_rect().size()`,
   `track_display_scale_change`, `enforce_floating_window_buttons_on_display`.
5. **Minimized guard**: cancel any covered transition without uncloaking into a hidden window
   (`cancel_covered_transition_uncloak`), pause a playing video, return without requesting a repaint.
6. FPS sampling, lazy Windows CJK font install (only if the filename needs it), one-shot startup
   fullscreen, floating-window position tracking, drag-and-drop.
7. **Input** (`note_stage("input")`): `prepare_floating_zoom_stage_for_input` first (freeze and
   sync the layered zoom state, fire any split right-click), then `handle_input(ctx)` — the whole
   key/mouse/gesture layer; it can switch media, so it exits early when a modal or the file menu
   is open.
8. Exit re-check, `apply_pending_window_title`, `update_bottom_overlays_visibility`.
9. **Texture update** (`note_stage("texture")`): `update_texture(ctx)` — decode/upload the current
   media. This runs *before* layout because a video's first frame reveals its real dimensions.
10. **Floating zoom stage** (Windows): `drive_floating_zoom_stage` advances `Travelling` /
    `Settling` and commits layered frames (§12.9). While it owns the window it is DWM-cloaked, so
    egui skips the solo image and control layout for that frame, but the frozen media is still
    painted so both flip-discard backbuffers keep the picture.
11. **Transition step** (Windows): `step_transition_cloak` runs before this frame paints (§12.4).
    Once the previous frame counted as final at its target, it flushes and uncloaks the main window
    underneath the still-covering ghost; one painted frame (or 50 ms) later it hides the ghost. A
    250 ms cap and a generation-tagged safety message bound the wait.
12. **Layout**: when `image_changed`, apply floating / maximized / fullscreen once, except when a
    fullscreen entry is already pending; deferred layout waits (`drive_pending_fullscreen_layout`,
    `drive_pending_floating_layout`) apply their fit only once the window has reached the target
    rectangle (120 ms bounded fallback).
13. **Draw** (`note_stage("draw")`): `draw_image`, then overlays in fixed order — video controls,
    manga video controls, manga zoom bar and toggle, FPS overlay, file action context menu,
    delete/rename modals, settings window, help, and the full-screen folder-jump loading card while
    a Gallery/Masonry scan has outlived the navigation delay. The title-bar cluster reserves room
    for the update chip before layout (`update_chip_width()`), so the chip appearing never shifts
    the buttons.
14. **Repaint schedule** (`note_stage("schedule")`): 0 ms while animating, 7 ms under masonry
    navigation, 16 ms while placeholders/queues are live, slower for background decode, a
    deadline for a timed UI auto-hide, and a long idle wait otherwise. An active floating-zoom
    stage keeps repainting through `Travelling` and `Settling`, but idles in ~8 ms slices during the
    60 ms settle grace so a scroll burst never pays a cloak/uncloak round trip. An active covered
    transition keeps 8 ms frames coming until its reveal lands. The event loop still wakes on
    input, so "idle" costs nothing.
15. **Diag and frame count** (`note_stage("present")`): just before Present,
    `note_transition_cloak_frame` counts this frame for an active covered transition only when it
    is final for the new layout and the live window rectangle matches the target within 2 px (the
    counted frame is presented after this call, which is why the step above can never uncloak
    before it is on screen). Then, when `diag::enabled()`, build `diag_frame_stats` (backlog,
    visible count, uploads, TTV samples) and emit one frame record.

### 4.1 Folder browsing chrome

Fullscreen manga modes can show a breadcrumb bar under the title bar: back/forward/up, clickable
path segments, child-folder popups, and drive roots. History is bounded (256 entries, 10 entries
in the hover popup, labels trimmed to 3 segments, a hover grace of 220 ms). Visibility persists
as `show_breadcrumb_bar`. A folder jump stores the travel position (and a masonry metadata
snapshot) so returning restores scroll context. In Gallery/Masonry the jump itself is resolved
off the UI thread: a cache hit applies immediately, otherwise `PendingFolderNavigation` holds the
scan's receiver while the previous folder stays fully rendered. After
`solo_navigation_loading_delay_ms` the full-screen card (`Loading folder...`, the folder name,
`Scanning images and videos`, a spinner and **Back**) is drawn; Back or Esc drops the request and
leaves the folder, list, selection, scroll and breadcrumb history untouched, and a late result is
discarded because every new jump clears the previous receiver. Address-bar file opens stay
synchronous (`navigate_to_breadcrumb_directory_sync`) so the requested file can be selected and
opened in the same call, and a history arrow restores its history index only when the scan
finishes on the folder it asked for. Each crumb's child-folder popup carries its own
persistent id and sets its own width from that parent's longest label: egui measures a popup area
once per id and then keeps that width while it stays open, so a shared id let one folder's long
name size every other folder's list.

The same bar text answers a right-click with a Copy menu (`src/app/ui/chrome_text.rs`): `Copy` on
a title-bar text segment, `Copy Path` / `Open Path` on the file name and on a crumb's folder. The
title bar deliberately is not egui-selectable — egui drops its label highlight on the next press
and its settled report does not survive the right-click that opens the menu — so the bar records
each segment's rect and text as it draws them, runs click/drag detection itself (double- and
triple-click still come from egui's gestures) and keeps character ranges, which is what both the
painted highlight and `Copy` read. `copy_path_separator` decides whether `Copy Path` writes `/`
or the native separator.

Code: `src/app/folder/list.rs` (list + travel), `src/app/folder/browse.rs` (cards, placeholders,
drive roots), `src/app/folder/breadcrumbs.rs`, `src/app/folder/history.rs`,
`src/app/folder/loading.rs` (pending scan + loading card), `src/app/folder/scan.rs`.

---

## 5. Solo media pipeline

Solo = the floating window and single-item fullscreen view.

### 5.1 `load_media_internal` (`src/app/media/load.rs`)

1. Reset pending masonry metadata preload; clear any pending media load and video-thumbnail
   placeholder.
2. Start an async file-size probe (the title bar must not call `fs::metadata` per frame).
3. Compose and truncate the window title.
4. Determine `MediaType` up front.
5. Optionally capture a placeholder texture of the currently visible media.
6. Drop the old textures/state, restoring the placeholder if the transition should stay visible.
7. Reset or defer zoom/pan/rotation depending on whether a placeholder is retained.
8. Resolve the same-folder list from `MediaDirectoryIndex`; on a miss keep a one-item list and
   start an async scan.
9. Route into the image path or the video path.

### 5.2 Directory indexing (`src/media_index.rs`)

- `lru::LruCache`, 64 directories by default.
- A known directory mtime revalidates after **250 ms**; an unknown mtime uses **2 s**.
- A miss spawns a background `jwalk` scan; the UI keeps the current item navigable meanwhile.
- Scans are anchored to the cached directory key so folder-navigation entries do not trigger
  child-folder scans.

### 5.3 Placeholder strategy

Something meaningful stays on screen while the destination warms up. Sources, in priority:

- a mode-switch placeholder captured when leaving strip/masonry,
- the currently visible solo frame when navigation should not flash blank,
- a cached video first-frame thumbnail while the live player starts,
- a decoded-image cache entry,
- during seamless video handoffs, the live texture itself.

Code: `src/app/media/swap.rs` (capture/drop/freeze), `src/app/ui/texture.rs` (apply).

The retained placeholder is never mutated in place: an upload allocates a fresh texture when the
slot is the retained placeholder, a streamed-frame sentinel (`texture_frame == usize::MAX`), or a
handle shared with `solo_image_texture_cache` (whose entry would otherwise go stale). Its
dimensions drive drawing, hit-testing, zoom math and the mode-switch camera while it is visible,
view state is not saved under an incoming path while it owns the camera, and a completed still
frame keeps it on screen until `update_texture` uploads the new frame, so a same-frame
Next/Prev still captures the visible view.

Next/previous navigation is the case where the frame must not be replaced: the previous image
stays painted and a playing video keeps playing until the next file is ready, and only after
`solo_navigation_loading_delay_ms` (default 500 ms) does a translucent spinner +
`Loading next image/video...` pill appear over it (`solo_navigation_loading_overlay_opacity`,
default 33%) instead of a black background.

### 5.4 Solo image path

1. Compute the expected display size, then a texture side through the shared LOD buckets, clamped
   to source size and `max_texture_side`.
2. Try `decoded_image_cache` (a `moka::sync::Cache` keyed by path + file stamp + side bucket,
   weighted, `DECODED_IMAGE_CACHE_MAX_BYTES = 384 MiB`, entries above 96 MiB skipped).
3. Otherwise ask `MediaLoadCoordinator` for an async first-frame decode, which directly captures
   JPEGs (never having to re-encode the raw buffer) rather than placing them in the cache.

Details that matter:

- GIFs are never served from the decode cache — one cached frame breaks animation.
- Animated WebP shows its first frame immediately and streams the rest (`webp_stream.rs`).
- A small LRU of solo textures (`SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES = 8`) makes neighbour
  preloads pay off. A cached entry is rejected and evicted when its GPU handle size no longer
  matches the recorded dimensions (an in-place upload from another file), and LOD refresh is
  skipped while a retained placeholder supplies the display dimensions.
- Non-animated images can request a higher-LOD refresh when zoom or viewport grows; refresh work
  that would not visibly improve is skipped, and a refresh may preserve the current view. A
  refresh is a background load (`start_async_image_lod_refresh` marks it silent), so it never
  flashes the Solo loading overlay; only a foreground open or next/previous navigation can show
  it, and the silent Solo video upgrade is excluded the same way.
- Floating-mode LOD considers the live zoom target so animated zooming keeps stable buckets.

Code: `src/app/solo/textures.rs`, `src/app/solo/lod.rs`, `src/app/ui/texture.rs`,
`src/app/cache_state.rs` (limits).

### 5.5 Solo video path

`start_async_video_load` (`src/app/media/solo_load.rs`) builds `VideoPlayer` on a worker through
`MediaLoadCoordinator`; in parallel the solo-probe system supplies a first-frame thumbnail. When
the player lands (`poll_pending_media_load`): install it, store dimensions in the metadata cache,
reapply floating/fullscreen layout, then keep frames flowing through `update_texture`. A tile-sized
player opened from Masonry or Gallery is the same load plus a staged swap to source resolution —
§10.7 describes that handoff.

A video texture remembers its source path and refuses to be reused for a different file.

### 5.6 Solo neighbour probing (`src/app/solo/probe.rs`)

`solo_wrapped_index_with_offset`, `build_solo_probe_offsets`, `schedule_solo_probe_window`,
`poll_pending_solo_probe`, `preload_cached_solo_image_textures_for_current_neighbors`:

- depth from the current visible-item equivalent, biased around the current index,
- neutral vs momentum depth (`SOLO_FULLSCREEN_PRELOAD_NEUTRAL_DEPTH = 6`,
  `..._MOMENTUM_DEPTH = 12`; texture-ready depths 2 / 4),
- momentum lingers for `SOLO_PRELOAD_MOMENTUM_LINGER = 1200 ms`,
- GIFs are skipped for the single-frame cache path,
- the coordinator is latest-only: a new request cancels the older one.

---

## 6. Multi-item fullscreen: Long Strip and Masonry

Both layouts share one pipeline: stable per-index dimensions → visible/near-visible set →
display-sized requests → pinned visible cache → bounded background decode → budgeted uploads.

### 6.1 `MangaLoader` (`src/manga_loader/`)

| Concern | File |
| --- | --- |
| Video-probe permits + per-index cooldown | `probe_gate.rs` |
| Capacity, queue and delay constants | `limits.rs`, `budget.rs`, `constants.rs` |
| Retry / probe-blocked / revive state machines | `states.rs` |
| Dimension probing helpers | `probe_dims.rs` |
| Diag tracing | `trace.rs` |
| Data types for the UI (`DecodedImage`, requests, results) | `types.rs`, `demand_types.rs` |
| The struct, its channels and probes | `loader.rs` |
| Screen-priority decode queue (shared with the UI) | `src/work_queue.rs` |
| Construction / teardown | `ctor.rs` |
| Dimension queueing, chunks, parking, warm-up | `dim_base.rs` |
| Read-only queries, demand accounting | `queries.rs` |
| The coordinator thread | `coordinator.rs` |
| Decode-failure retry bookkeeping | `retry.rs` |
| One tile's decode (image or video) | `decode.rs` |
| Prefetch/demand window maths | `prefetch.rs`, `demand.rs` |
| Draining results into the UI | `take.rs` |
| Clear/forget/cancel family | `cache_control.rs` |
| Per-index backoff and bookkeeping | `backoff.rs` |
| Video-thumbnail revive scheduler | `revive.rs` |
| Visible-tile retries | `retry_visible.rs` |
| Uploaded texture LRU | `texture_cache.rs` |
| Tall-page strip cutting (vertical tiling) | `tiling.rs` |

### 6.2 Unified `Demand` / `DemandPlan`

Hand-sequencing preload ranges from the UI is gone. `MangaLoader::demand(&Demand)` takes the
current UI state (visible indices, anchor, layout, LOD target side, filters, scroll direction)
and returns a `DemandPlan` (prefetch capacity hint, pinned set). `take` then
hands decoded textures and dimension updates back on the UI thread. One call per frame decides
everything — see `queries.rs::demand_outstanding` for "is the pump needed" and `take.rs` for the
result drain.

### 6.3 Bounded worker topology

- decode queue: `src/work_queue.rs`, bounded by the screen's keep window and capped at
  `MAX_PENDING_REQUESTS = 512`
- decoded result mailbox: 128 (`MAX_PENDING_UPLOADS`)
- dimension request/result channels: 64 each
- decode workers: a dedicated `rayon::ThreadPool` of `decode_worker_thread_count()` threads —
  `available_parallelism - 2`, clamped to 1-6, each set `THREAD_PRIORITY_BELOW_NORMAL` at start
  (`ctor.rs`), so background decodes never compete evenly with the UI thread, thumbnails or the
  global rayon pool
- dimension probes: their own `manga-dimension-worker` OS thread (`ctor.rs`), never a
  `decode_pool` slot — a folder of slow video probes used to occupy every decode worker and
  starve the tiles that needed a thumbnail
- large buffers a decode is done with are released through `defer_large_drop`, a single
  `bg-large-dropper` thread, so a `VirtualFree` of a 100 MiB frame never runs on the UI thread

The decode queue is not a FIFO channel. It is a shared `WorkQueue` the UI thread re-keys while
work waits, so a bounded channel can no longer wedge a visible tile behind a scroll burst — the
reason the old 256/128 channels were replaced.

Plus the UI-side decoded mailbox (`MANGA_DECODED_MAILBOX_MAX_ITEMS = 64`,
`..._MAX_BYTES = 512 MiB`), which keeps speculative results off the draw path.

### 6.4 Dimension-first layout

Layout must be correct before textures exist, so dimensions are cached independently of decode:

- batch lookup from `metadata_cache` on list change,
- the first visible chunk is probed eagerly, the rest in the background,
- masonry can defer a layout invalidation while the user is moving and flush it after settling.

If probing stalls, `seed_fallback_dimensions_for_range` plants conservative sizes
(`FALLBACK_IMAGE_DIMENSIONS = (1200,1600)`, `FALLBACK_VIDEO_DIMENSIONS = (1920,1080)`) so the
warm-up overlay finishes; real probes replace them later. Every planted or guessed size is also
recorded in `fallback_dimension_indices`, which is what keeps a guess from becoming a fact:
`dimension_cache` rejects a fallback that would overwrite a real probe, a deferred or empty video
decode never writes `1920x1080` at all, and `activate_masonry_authoritative_dimension_lock()`
refuses to lock while `has_fallback_dimensions()` is still true — so the folder metadata snapshot
is never persisted from invented geometry, and the layout cannot freeze on a guess. Warm-up
pauses when leaving masonry, resumes when the list signature is unchanged. The warmup modal's
minimize keeps the batch tick advancing while minimized, so background probing continues
instead of stalling until restore; its close pauses into Gallery with the probed dimensions
persisted to the folder snapshot, so re-entering Masonry resumes the warmup where it left off
(`cancel_masonry_metadata_preload_to_gallery` in `preload_meta.rs`).

Code: `src/manga_loader/dim_base.rs`, `src/app/masonry/dim_cache.rs`,
`src/app/manga/preload_meta.rs`.

### 6.5 Directional prefetch

Look-ahead `2×`, look-behind `1×` visible equivalents; floors 12/6, caps 256/128
(`limits.rs`). Strip uses *fractional* visible equivalents so three partially visible tall pages
do not inflate the window.

### 6.6 Screen priority

What the viewport shows always wins, and it wins on the frame the viewport moves, not on the next
throttled preload pass:

- **Bands** (`limits.rs`): visible-repair `-200_000`, jump destination `-150_000`, on-screen
  `-100_000 + rank`, speculative `>= 0`. `rank` is the visible tile's position in serve order.
- **Serve order** (`app/manga/spatial.rs::manga_visible_serve_order`): visible tiles ordered by
  their on-screen top, reversed while scrolling down, so the row the viewport is about to reveal
  is decoded first.
- **Heartbeat** (`app/manga/demand.rs::manga_retarget_pending_loads`): every frame whose visible
  set changed re-keys the whole pending queue from the current screen
  (`manga_loader/prefetch.rs::retarget_pending`). Queued work is never decoded at a stale priority.
- **Drop radius**: pending work outside the keep window — the prefetch window plus
  `SCREEN_DROP_RADIUS_SCREENS = 2` viewports on each side — is removed instead of decoded, and its
  `loading_indices` mark is cleared so the tile re-requests itself when it comes back. A fling
  therefore stops paying for the region it left behind, and nothing is lost permanently.
- **`loading_indices` invariant**: the mark is inserted *before* `scheduler.submit()` wakes the
  coordinator, and `coordinator_loop` holds an RAII guard that clears it on every exit path. The
  reverse order let a fast worker finish and remove a mark that the submitting thread had not
  written yet, stranding the index as "loading" forever — a permanently blank tile.
- **Worker side** (`manga_loader/coordinator.rs`): the coordinator dispatches one slot at a time
  (not one whole `num_threads` wave), lowest priority first. An on-screen head is decoded on the
  coordinator thread itself so it starts even while every pool thread is still busy with the
  previous wave. A deeper batch would only make queued work staler before a worker could start it.

The same policy runs the folder-placeholder thumbnail workers (`app/workers.rs`): the draw path
re-keys every card it paints to the top band ordered by screen position, and
`folder_placeholder_thumbnail_refresh_priority` demotes cards that stopped being painted and drops
the ones that have been off screen longer than
`FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_DROP_AFTER`.

Home/End jumps and scrollbar drags take the `prime` path: the destination is a
`PRIORITY_JUMP_TARGET` request and nothing is cancelled. In-flight and queued decodes for the
region left behind still complete into the texture cache, and scrolling back to them is a redraw.
Only navigation that leaves manga mode entirely (exit, returning from a strip, a list change)
calls `cancel_all` and bumps the generation.

### 6.7 Self-healing visible tiles

Recovery path when the UI shows a placeholder but the loader believes the index is satisfied:

- `RetryRepair::{None, ForceReload, ResetState}` — plain retry, quality upgrade, stall heal.
- `ResetState` clears in-flight bookkeeping so a hung decode cannot block the tile forever.
- Retry backoff 250 ms → 4000 ms, at most 3 attempts.
- A stalled placeholder heals after `MANGA_PLACEHOLDER_STALL_RETRY_MS = 900 ms`.
- Texture miss heal: after `MANGA_TEXTURE_MISS_HEAL_AFTER = 1500 ms`, at most
  `MANGA_TEXTURE_HEAL_MAX = 3` per `MANGA_TEXTURE_HEAL_WINDOW = 30 s`.
- Spinner appears after `MANGA_PLACEHOLDER_SPINNER_AFTER = 300 ms`, capped at 64 per frame, and
  stays on from the grey placeholder through the low-resolution preview until full quality or
  native resolution lands: `manga_texture_missing_since` is one continuous timer for both cases,
  so a quality upgrade no longer restarts the wait and flashes the spinner off and on. The timer
  wakes the idle loop at the threshold, and the spinner rect is clamped to the clipped tile.

Code: `src/manga_loader/retry.rs`, `src/manga_loader/retry_visible.rs`, `src/app/manga/demand.rs`.

### 6.8 LOD buckets and target sides

Shared buckets `96,128,192,256,384,512,768,1024,1536,2048,3072,4096`
(`manga_loader/constants.rs::LOD_SIDE_BUCKETS`). Requests round up to the next bucket, are
clamped to source size and `max_texture_side`, and the loader tracks the highest side loaded per
index to skip redundant work.

Policy knobs in `ImageViewer` (`src/app/mod.rs` consts):

- `MANGA_DYNAMIC_TARGET_MIN_SIDE = 192`, `MANGA_DYNAMIC_TARGET_OVERSCAN = 1.35`
- masonry floors `MANGA_MASONRY_DYNAMIC_TARGET_MIN_SIDE = 96` (dense: 64)
- upgrade hysteresis `MANGA_TEXTURE_UPGRADE_MIN_DELTA_SIDE = 64`, `..._MIN_RATIO = 1.12`
  (masonry 96 / 1.24)

Code: `src/app/manga/lod.rs`, `src/app/manga/masonry_lod.rs`, `src/app/manga/upload.rs`.

### 6.9 Masonry quality refinement

During movement, masonry caps target sides and defers invalidations; once motion settles a
visible-only refine pass sharpens tiles: `MASONRY_QUALITY_REFINE_SETTLE_MS =
MANGA_SETTLE_DEBOUNCE_MS = 600` (it used to be 45 ms), `..._MAX_FRAMES = 12`. The refine pass is
what turns the cheap navigation-sized tiles of a sweep into sharp ones, so it may only start once
`manga_settle_debounce_remaining()` is `None` and no navigation, deferred mipmap work or metadata
preload is still in flight. Held freehand autoscroll is tracked separately from wheel/drag so the
loader's visible index stays in sync after large jumps.

`manga_navigation_active_for_heavy_work()` (`src/app/manga/visible_index.rs`) is the single
"is the viewport moving" predicate the whole policy hangs off: a scrollbar drag, autoscroll,
wheel input within `MANGA_WHEEL_NAV_GRACE_MS = 150 ms`, a pan, a zoom held down, an unsettled
scroll target (`> 0.25 px`), a seek drag, or a GIF scrub. Heavy work (uploads, refine passes,
mipmap upgrades, folder-card thumbnails) stands down while it is true.

Standing down is not the same as being woken up again, so `manga_settle_upgrade_wake()` in the
same file returns how long the idle loop may sleep before the policy flips: the scrollbar and
autoscroll motion windows *and* `manga_settle_debounce_remaining()`. Without the debounce term
the loop parked through the moment settle expired and the Stage-2 full-quality upgrade never
started, leaving visible tiles at preview resolution until something else asked for a repaint —
the symptom showed up after `End`/`Home` jumps, scrollbar drags and pans, all of which leave the
loader idle with the debounce still running.

Settling is a numeric contract, not only a policy one. The wheel spring
(`manga_tick_wheel_scroll_animation`) and the inertial lerp (`manga_tick_scroll_animation`)
integrate in `f64` although the UI struct keeps `manga_scroll_offset`, `manga_scroll_target` and
`manga_scroll_velocity` as `f32` (`src/app/manga/scroll_input.rs`): at deep offsets (≳ 2^16 px)
one `f32` ULP is coarser than `INTERIOR_SNAP_POSITION_EPSILON = 0.05`, so an `f32` spring stalls
exactly one ULP from its target with velocity `≈ ω·ULP/2`, never satisfies the epsilon test, and
returns "still animating" forever. `manga_scroll_exact_offset: Option<f64>` carries the exact
position; it auto-resyncs from the `f32` field whenever anything else writes that field (layout
clamp, scrollbar drag, tests) and is cleared on stop and on settle. Boundary snapping keeps its
`max_scroll·EPSILON·4` tolerance because there the target is itself unrepresentable; interior
targets use the flat epsilon only. Any never-settling spring leaves
`manga_navigation_active_for_heavy_work()` true forever — navigation LOD stays pinned, refine is
deferred, the 150 ms wheel grace never expires — so this is what keeps the policy above honest at
the bottom of a very long strip. In the same spirit, a resident paused Solo player no longer takes
the repaint slot (`app_loop` only honours `video_player.is_some()` outside manga mode), which had
been skipping `manga_settle_upgrade_wake()`, the spinner wake and the demand wake.

### 6.10 GPU upload discipline

Decoded payloads never touch a texture from a worker:

- results land in the UI mailbox,
- uploads are sorted into visible / near-visible / far bands,
- the batch size adapts to backlog, measured p95 upload cost and FPS:
  base 6, min 3, max 20 (`MANGA_UPLOAD_BATCH_BASE/MIN/MAX`),
- soft budget `MANGA_UPLOAD_P95_SOFT_BUDGET_MS = 4.5`, hard `7.5`,
- masonry navigation forces the minimum batch,
- every upload goes through `texture_upload::upload`.

Two budgets stop a pass from owning the frame, both scaled off the display's frame period
(`current_frame_budget_ms()`) so a 144 Hz monitor gets proportionally less work per frame than a
60 Hz one:

- a **wall-clock budget** (`manga_inline_upload_budget_ms`): 25 % of a frame clamped to 0.8-2 ms
  while navigating, 45 % clamped to 1.8-6 ms when idle,
- an **RGBA byte budget** (`manga_upload_byte_budget`): 1 MiB per frame-budget millisecond
  clamped to 4-14 MiB while navigating, 1.6 MiB/ms clamped to 6-24 MiB when idle, checked against
  the queue as it drains.

If the previous VSync-paced frame that uploaded textures already ran past 1.35× the frame period
(which includes `SwapBuffers`), `manga_should_backoff_uploads` skips uploads for one cooldown
frame instead of adding another pass to an already late frame.

Code: `src/app/manga/mailbox.rs` (batch limit), `src/app/manga/process_loads.rs`,
`src/app/manga/video_textures.rs`.

### 6.11 `MangaTextureCache`

Pinned set (`HashMap`, visible indices) plus unpinned LRU. A plain LRU would evict on-screen
tiles. Retention is a byte budget (`texture_cache_vram_limit_mb`, default 1024 MiB, applied with
`set_max_bytes`): entries are released least-recently-used and only when the resident bytes
(uploaded textures plus the CPU sources kept for tiled pages) exceed it. The per-frame
evict-all-the-time path is gone, so a returning tile that still fits is redrawn instead of
decoded again. `cache_capacity_target` in `src/manga_loader/prefetch.rs` survives only as a
prefetch/preload sizing hint (clamped to `MANGA_CACHE_MIN_ENTRIES = 64` … 1024);
The byte budget is the only eviction trigger — there is no entry-count ceiling, so a folder
whose tiles fit stays fully resident however many items it has.

Resident bytes are a running total updated by every insert, remove, texture replacement and
tiled-slot GPU upload/release, so each budget check is O(1) instead of summing every cached
entry per upload. Tiled slots are only mutated through `set_tiled_slot_gpu` and
`evict_tiled_*` for the same reason; the cache tests compare the total against a full
recomputation.

A page too tall for one texture is a `TiledMangaTexture`: the CPU source is kept in
`MangaTileSlot`s and each visible strip is uploaded on demand, so the entry's resident bytes are
the uploaded tiles *plus* the CPU source the rest of the strips will come from. That CPU copy is
what makes a tall page re-upload instead of re-decode, and it is why those bytes count against the
budget here rather than only the GPU side.

### 6.12 Tall-page vertical tiling (`src/manga_loader/tiling.rs`)

An 800×20000 webtoon page does not fit one GPU texture. Squeezing it into `max_texture_side`
would shrink an 800 px-wide strip to 164 px, so the page is decoded once at full width and cut into
horizontal strips instead:

- `should_tile_vertically(width, height, max_texture_side)` triggers when `height >
  max_texture_side`, or when `height > MANGA_TALL_TILE_MIN_HEIGHT = 4096` **and** `height >=
  2 × width` (`MANGA_TALL_ASPECT_RATIO`) — so a 4096×2160 image stays one texture.
- `compute_tall_tiled_dimensions` caps only the **width** (`target_width_side.min(max_texture_side)`)
  and then clamps total RGBA bytes, which is what keeps a tall page sharp edge to edge.
- `slice_rgba_into_vertical_tiles` cuts strips of `MANGA_TILE_HEIGHT = 2048` px into
  `DecodedTile { y_start, height, color_image }` on the decode thread, and
  `rgba_slice_to_color_image` builds each strip's `egui::ColorImage` there too rather than on the
  UI thread.
- Uploading and evicting strips is `visible_tile_range` / `eviction_keep_tile_range` plus
  `MangaTextureCache::set_tiled_slot_gpu` / `evict_tiled_*`, driven by the same screen bands as
  any other texture.

A single decoded page therefore never exceeds `MAX_UPLOAD_RGBA_BYTES` (256 MiB) as one payload,
and the memory a tall page really costs is spread across the strips that are on screen.

### 6.13 Layout caches

- Long Strip: cumulative Y-offset vector (index → start/end) plus cached total height.
- Masonry: per-item absolute slot rectangles, aspect-fit display rect inside each slot, cached
  content height.
- Both can build a `manga_spatial` index from those bounds, and both rebuilds are measured
  separately (`MasonryLayoutRebuildMs`, `MasonrySpatialRebuildMs`).
- The grid layout cache is keyed by layout kind (`masonry_layout_is_gallery`): restoring Gallery
  with a cached Masonry layout (or the reverse) invalidates it instead of reusing rects from the
  other kind, and a video-resume traversal rebuilds when discovered dimensions changed or the
  restored kind differs.
- Video tiles use *source* dimensions for bounds; downscaled output frame size never feeds back
  into layout.

### 6.14 Video-thumbnail probe gate and revive windows

First-frame extraction opens a real pipeline that seeks and prerolls; unconstrained probes
saturate disk and worker pools. `probe_gate.rs` enforces:

- permits between `MIN_CONCURRENT_VIDEO_PROBES = 2` and `MAX_CONCURRENT_VIDEO_PROBES = 8`
  (cores / 4),
- condvar acquisition with `VIDEO_PROBE_ACQUIRE_TIMEOUT = 400 ms`,
- on timeout the worker degrades to cheap shell/fallback dimensions instead of parking,
- a per-index `VIDEO_PROBE_COOLDOWN = 5 s`,
- RAII `VideoProbePermit` threaded from first-frame extraction into dimension probing, with a
  thread-local depth so one tile cannot take two permits.

Since 0.4.3, a failed or timed-out thumbnail does not burn retry budget: it parks the pump and
opens a **revive window** (`revive.rs`) after 1 s, doubling to a 10 s ceiling, at most 4 revives
(`VIDEO_THUMBNAIL_REVIVE_*` in `states.rs`). Only an open window schedules a wake-up, a refused
window is not demand, and a live decode is never revoked. Hover can accelerate a revive
(`accelerate_video_thumbnail_revive`); the UI's parked wake-up polls at 250 ms
(`MANGA_DEMAND_PUMP_INTERVAL = 100 ms`, wake capped at 250 ms).

---

## 7. Visible-item queries

Small folders use a linear scan (`manga_collect_visible_indices_linear`). Larger ones use
`rstar::RTree` through `src/manga_spatial.rs` (`SpatialRect { index, min, max }`,
`query_indices`, `query_vertical_band`): overlap semantics match the linear path exactly, results
are sorted and deduplicated, and strip mode uses a very wide synthetic X range because
visibility is Y-only.

Backend from config `manga_virtualization_backend`: `linear`, `rtree`, or `auto` (R-tree at
`MANGA_VIRTUALIZATION_AUTO_RTREE_MIN_ITEMS = 2048`). Code: `src/app/manga/spatial.rs`.

---

## 8. Cache hierarchy

| Tier | Where | Key | Bound |
| --- | --- | --- | --- |
| Persistent metadata (redb) | `src/metadata_cache/` | path | byte budget only (`metadata_cache_max_size_mb`, 1024 MiB default), prune every 60 s |
| RAM mirror of that cache | `src/metadata_cache/cache.rs` | path | 16,384 entries |
| Solo decoded images (`moka`) | `src/app/mod.rs`, `src/app/cache_state.rs` | path + stamp + side bucket | 384 MiB weighted, entries > 96 MiB skipped |
| Solo textures (LRU) | `src/app/solo/textures.rs` | `cache_key` + side | 8 entries |
| Directory lists (LRU) | `src/media_index.rs` | directory | 64 directories |
| Strip/Masonry textures | `src/manga_loader/texture_cache.rs` | index + path | 64–1024 entries, byte budget above |
| Masonry folder metadata | `src/app/masonry/dim_cache.rs` | folder | RAM snapshot, limits from `masonry_metadata_ram_cache_limit_bytes` |
| Fullscreen view state | `src/app/fullscreen/view_state.rs` | path | RAM only, opt-out via `fullscreen_remember_view_state_in_ram` |
| Folder travel positions | `src/folder_travel_cache.rs` | `cache_key::TravelLayout` | 256-entry mirror, 64 MiB file, write queue 256 |

### 8.1 Persistent metadata cache (`src/metadata_cache/`)

- Backed by `redb` at `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb`, temp fallback.
- One table: dimensions + file-type code + animated flag. Thumbnails are gone.
- Each record names the epoch that wrote it (`DIMENSION_RECORD_EPOCH`); a record from before the
  epoch column decodes as epoch 0. A **video** dimension below the current epoch describes the
  coded frame rather than the displayed one (pre-PAR/rotation probes), so the lookup reports a
  miss and the file is re-probed; image dimensions were never affected and stay cached.
- Dimension records store the raw coded size plus orientation/crop and the `probe_flags` bits of
  the standards consulted (schema bumped in 0.5.5): a lookup only trusts a record whose flags
  satisfy its own `MetadataOptions` — a record probed with EXIF off cannot serve an EXIF-on
  lookup — and the display size is derived per options. Dimension probes use the
  `for_dimension_probe` subset, so ICC is never parsed just to size a tile.
- `SizeLimitedFileBackend` enforces `metadata_cache_max_size_mb` as a write gate, and the idle
  prune enforces the same budget by evicting the oldest-written records first (each record carries
  a `cached_at_secs` write age; rows migrated from older shapes have age 0 and go first).
- Older record shapes are **migrated in place on open**, not wiped: the pre-schema 5-field row and
  the schema-2 13-field row decode with zero stamp/age and are rewritten in the current shape
  (`SCHEMA_VERSION` in `src/metadata_cache/encode.rs`). Only a pre-split database (legacy thumbnail
  tables) or redb corruption still rebuilds the file wholesale.
- Lookups hit the RAM mirror first and fall back to disk; dimension-record reads are deferred to
  the writer thread, never performed on the UI path.
- Shutdown handshake: `request_metadata_cache_shutdown()` sets the flag, pokes the writer with the
  shutdown op and waits for `CACHE_WRITE_ACTIVE` to drain, so the fast-exit path never leaves the
  file mid-write. Tests can drive it through `test_hooks.rs`.

### 8.2 Cache-key identity (`src/cache_key.rs`)

One function, `key(path, KeyScope)`:

- `Bare` — byte-identical to redb keys (no suffix),
- `TextureSide(side)` — `#ts{side}` for RAM/GPU texture caches,
- `TravelLayout(layout)` — `#{layout}` for travel state.

Absolute paths are kept, relative ones canonicalized, Windows case folded, empty rejected.

---

## 9. Image and animation architecture

### 9.1 Static path (`src/image_loader/`)

`zune-image` handles jpg/jpeg/png/webp/bmp/psd (`zune.rs`); `image` handles ico/tiff and acts as
fallback (`image_decode.rs`). Techniques:

- camera RAW (`wic_raw.rs`, `raw_preview.rs`; extensions in `constants.rs::RAW_IMAGE_EXTENSIONS`): recognized by extension and container header (TIFF-container RAWs need the extension to tell them from plain TIFF; signature-less containers such as old Minolta MRW/MDC, Kodak fixed-format `.raw`, and ARRI `.ari` fall back to the extension alone) and demosaiced full-size through system WIC codecs — never a bundled decoder — so coverage is per-machine: the Microsoft Raw Image Extension (or a vendor codec) must be installed for a format, and an undecodable file becomes a decode error, not dropped media. Grid/thumbnail requests prefer the maker's embedded JPEG preview (pure-Rust `zune-jpeg`) or a WIC thumbnail/codec-scaled decode, and if WIC cannot open the container at all (e.g. Sigma X3F) that embedded preview alone still renders.
- `imagesize` header probing before any allocation (`probe.rs`),
- `memmap2`-backed reader with a buffered fallback (`reader.rs`),
- decode budget from the header (`budget.rs`): the ceiling is the `max_decode_megapixels`
  setting (default 256 MP, decimal megapixels, published into an `AtomicU64` by
  `set_max_decode_megapixels`). The 8-1024 range in the registry table bounds the slider only: the
  number box and a preset file accept any larger value and it is honoured, with
  `ABSOLUTE_MAX_DECODED_PIXELS = 1,000,000 MP` as the single backstop. `MIN_DECODE_ALLOC_BYTES =
  256 MiB` is the floor of the header-derived `max_alloc`, whose ceiling is the setting itself
  (`4 x ceiling + 128 MiB` of decoder scratch) rather than a fixed constant. The order of the two
  checks matters: the ceiling runs first, so a file that is simply too big reports the ceiling
  rather than a memory problem,
- `large_decode.rs`: decodes whose header declares more than `large_decode_threshold_megapixels`
  (default **16 MP**) take a permit (`parallel_large_decodes`, default 1, `MAX_PARALLEL_LARGE_DECODES
  = 2`) that yields to rayon (never parks, bounded wait) so a masonry sweep cannot hold several
  gigabyte-sized frames at once, and a wait longer than `LARGE_DECODE_WAIT = 20 s` decodes anyway
  rather than failing the load. The threshold is one atomic both this gate and the memory guard
  read, so everything at or below it stays fully parallel,
- `memory_budget.rs`: one `GlobalMemoryStatusEx` before an oversized decode; a file above the
  threshold that needs more than `DECODE_AVAILABLE_RAM_SHARE = 0.5` of the available physical
  memory is refused with a message naming the setting instead of thrashing the pagefile. Files
  below the threshold are never refused, and an unknown memory reading disables the guard rather
  than guessing,
- `fast_image_resize` for the hot resize, `image::imageops::resize` only when FIR rejects the
  buffer (`src/image_resize.rs`),
- three decode fast paths ahead of the general one (`decode_static.rs`): an embedded **EXIF IFD1
  thumbnail** when the requested side is ≤ `MAX_EXIF_THUMBNAIL_TARGET_SIDE = 512`
  (`exif.rs`), the C **`libwebp`** decoder which scales inside the decoder for static WebP
  (`webp_native.rs`), and a `libjpeg-turbo` path (`turbojpeg_decode.rs`, the default-on
  `turbojpeg` feature; `--no-default-features` drops it and JPEGs decode through zune). Each
  falls through to the zune/`image` path when it declines, so a failed fast path costs a
  header read, not a failed load,
- natural sort of directory entries (`sorting.rs`), `.lnk`-to-folder resolution
  (`shortcuts.rs`).

### 9.2 GIF (`gif_decode.rs`)

`gif` + `gif-dispose` for frame decode and disposal. Frame counting/delays come from a
block walk that skips pixel data instead of LZW-decoding every frame. GIFs under
`GIF_FULL_DECODE_BUDGET_BYTES = 1 GiB` (estimated decoded size) stream like WebP: first frame
immediately, the rest from a background worker into the same all-frames-in-RAM store, so
seeking is a plain frame swap. Past that budget, a sliding window
(`GIF_FRAME_WINDOW_SIZE = 72`) keeps RAM bounded, with the next window prefetched in the
background during playback. Since 0.4.3 a corrupt GIF is marked unloadable immediately instead of being retried in
strip/masonry.

### 9.3 Animated WebP (`webp_stream.rs`, `webp_frames.rs`)

Two phases: decode the first frame for immediate display, then stream the rest over a bounded
channel (`WEBP_STREAM_CHANNEL_CAPACITY = 96`) once the item is actually in use. Detection is
memoized per file stamp so dense browsing does not re-probe the same file.

Animated PNG (`apng.rs`) follows the same two phases. A chunk walk (no decoding) finds `acTL`
before the first `IDAT` for detection and the declared frame count for the stream-plan budget;
zune-png iterates the frames (poster excluded via `is_part_of_seq`) and this crate composites
each rect onto a full-canvas buffer with its own rect-local blend/dispose handling — zune's
built-in post-processing clears the whole canvas on BACKGROUND disposal. Which formats stream
is decided in one place (`anim_stream.rs`: `animation_stream_kind` + the streaming dispatcher),
keyed on each format's budget.

### 9.4 Shared animation interface (`animation.rs`)

`set_frame`, `position_fraction`, `current_delay_ms`, `update_animation` etc. work for GIF,
animated WebP and APNG alike, which is what lets one seekbar serve all of them (§12.6).

In strip/masonry the focused animation prepares on a worker thread (`manga_anim_preps`):
scrolling never decodes on the UI thread, and the tile keeps its thumbnail until the prep
lands, exactly as video tiles keep their placeholder. Losing focus parks the animation at its
current frame (`manga_anim_resume_by_path`, keyed by path like video preview resume): the tile
texture already shows that frame, decoded frames stay resident, and refocusing restarts the
stream past them (`skip_frames`) and jumps back to the parked frame once resident. Entering
Solo seeds the same frame as a pending resume applied when the stream reaches it; leaving Solo
transfers the decoded frames to the manga entry (a one-frame stub stays in the Solo slot), so
the placeholder resumes where Solo stopped. The park is written at every drop of the decoded
frames — focus loss, the ±5-visible eviction, and the runtime-cache clear — so far jumps
(Home/End) keep the position; the stream drain applies a pending resume the tick its frame
lands and playback/upload hold still until then, like Solo's pending-resume hold. Animation
prep has no navigation guard: mouse scrolling/hover spawns it instantly, and only a
physically held keyboard scroll binding (`manga_keyboard_navigation_held`) delays it until
release. `anim_hover_delay_ms` (default 0) additionally gates prep/stream start on focus
stability: any focused-index change resets the timer, so every scroll source — wheel,
scrollbar, PageUp/PageDown, Home/End, arrows, autoscroll, programmatic jumps — is covered
without per-input tracking, and the tile shows the loading spinner during the wait. Videos share that trigger policy in `manga_update_video_focus` (instant spawn/
seek/play on mouse focus; held-key hold deferring all three to the release frame via
`manga_video_pending_play_after_paint`) while keeping the navigation-activity guard for
heavy work (LOD, mipmaps, demand); their positions are
recorded at the matching drop points (`clear_manga_video_players`, Solo-internal navigation).

### 9.5 Image metadata (`src/image_metadata/`)

One gated pipeline, driven by `MetadataOptions` (`types.rs`): EXIF on by default; IPTC, XMP,
C2PA, ICC and MakerNotes opt-in, with the XMP orientation/adjustments sub-toggles counting only
while XMP itself is on. Disabled standards are never extracted, let alone parsed.

- `extract.rs` pulls raw chunks out of JPEG, PNG, WebP, GIF, TIFF-based RAW and ISOBMFF
  containers; the per-standard parsers (`exif_parse`, `iptc`, `xmp`, `c2pa`, `icc`, `makernotes`)
  summarize them into `ImageMetadataSummary`. RAW containers that hide their metadata (CR3, RAF,
  X3F, …) fall back to the installed WIC codec for only the enabled standards still missing
  (`merge_wic_raw_fallback`), opened once alongside the RAW probe.
- `apply.rs` turns the summary into display-ready pixels: orientation, XMP crop and tonal
  adjustments, and ICC-to-sRGB. Static, tiled, GIF and WebP decodes apply it before downscaling
  and report the oriented display size, while decode limits keep the stored frame size. The
  EXIF IFD1 thumbnail fast path compares oriented aspect ratios and is bypassed when the
  primary carries ICC, XMP override/adjustments or MakerNotes (§9.1).
- The same summary feeds the detached **View Metadata** window (`src/app/dialogs/metadata.rs`,
  §12.3): one card per present standard, raw vs display dimensions, active transforms, and a
  copyable plain-text report. Probes are cached per option mask, so a Settings toggle refreshes
  it live and repeat frames are RAM lookups.
- Toggling any `metadata_*` setting invalidates the metadata, texture and layout caches and
  reloads the active views; dimension lookups answer any enabled subset from the stored raw
  size plus probe flags (§8.1), so flipping EXIF off never needs a re-probe of untouched files.

---

## 10. Video architecture

### 10.1 Pipeline (`src/video_player/player_init.rs`, `create.rs`)

`playbin3` with `playbin` fallback, `glib::filename_to_uri` for the URI, plus an audio bin with
volume and `autoaudiosink`. On Windows with the `wgpu` DX12 backend, full-resolution playback prefers
`d3d12upload → d3d12convert → appsink` (`video/x-raw(memory:D3D12Memory),format=BGRA`) or
`d3d11upload → d3d11convert → appsink` (`video/x-raw(memory:D3D11Memory),format=BGRA`) with
automatic fallback to `NV12` / `RGBA` caps (`videoconvert → appsink`) when zero-copy links fail or
hardware decoding is disabled. Borrowed NT handles are extracted and synchronized in `d3d12.rs` /
`d3d11.rs`, imported into `wgpu` via `OpenSharedHandle` (`src/wgpu_shaders/d3d_video.rs`), while
`NV12` frames render via the WGSL compute/fragment conversion path (`src/wgpu_shaders/nv12_video.rs`)
and CPU consumers/fixed-dimension thumbnails use `RGBA`.

The `deinterlace` element playbin inserts into its video bin is configured from
`element-setup` (`configure_deinterlace_element`, `player_init.rs`) for both `playbin` and the
`playbin3` fallback: `mode=auto` keeps progressive streams bit-exact and skips interlaced caps
the element cannot handle, `method=yadif` matches ffmpeg's `yadif=0:-1:0`, and `fields=top`
keeps 1:1 output cadence instead of doubling frames.

Before any of that runs, `player_init` calls `container_guard::reject_pathological_container`
(`src/video_player/container_guard.rs`). `qtdemux` walks nested ISO-BMFF boxes recursively on its
streaming thread, so a file whose boxes nest a few thousand levels deep overflows that stack and
takes the process down with `STATUS_STACK_OVERFLOW` — not catchable by a panic hook or a bus
error. The guard is an iterative walk bounded by `MAX_CONTAINER_DEPTH = 64` and
`MAX_CONTAINER_BOXES = 200_000`; it only walks files whose first box is a known
QuickTime/MP4 type, so Matroska, AVI and Ogg pay one 8-byte read. `reject_pathological_container`
guards the dimension probe and the thumbnail path as well as playback.

### 10.2 Decoder discovery and rank policy (`env.rs`, `decoders.rs`, `demotions.rs`,
`candidates.rs`)

- Infer the GStreamer prefix from the loaded DLL, search `PATH` and common installs, prepend
  `bin`/plugin dirs, set `GST_PLUGIN_SCANNER`, and point `GST_REGISTRY` at a writable per-user
  path.
- Ranks via `GST_PLUGIN_FEATURE_RANK`: D3D12 first, D3D11 next, the D3D12 AV1
  decoder deliberately below D3D11 AV1 (it has hung pipelines on some NVIDIA drivers). Ranks are
  applied before any `gst::init` and re-applied on live features afterwards, because probe
  workers may initialize GStreamer first.
- The same string keeps the software `avdec_*` decoders at `MARGINAL` (64) instead of `NONE`:
  hardware (1024/512) still wins every autoplug, but a `force-sw-decoders` pipeline — every
  first-frame extraction — can still pick `avdec_h265` instead of walking away from the file.
  That is what returns a real thumbnail for HEVC/H.265 before the chain falls back to the shell.
- MPEG-2 is the one codec whose hardware decoders are deliberately outranked:
  `avdec_mpeg2video` is ranked 2048 in every mode (even `disable_hardware_decode`), because the
  DXVA/NVDEC MPEG-2 decoders output blocky combing on interlaced DVD video and strip the
  `INTERLACED|TFF` buffer flags `deinterlace` needs. The hardware decoders keep lower positive
  ranks, so one still takes over when the software decoder is not installed.
- Hardware tiers demote under pressure — `d3d12 → d3d11 → software` — for the rest of the
  session, with a 60 s cooldown before a demoted factory can be reinstated.

Every blocking GStreamer call (`set_state`, seek, query) goes through
`gst_threads.rs::run_gst_with_timeout` with a hard timeout, so a wedged decoder cannot freeze the
UI thread: the load fails with "Timed out", the tier is demoted and playback retries one level
down. The player also watches itself — no frame for ~3 s after a 3 s grace (excluding buffering,
EOS and in-progress seeks) demotes the AV1 hardware decoders immediately — so the next AV1 file
never pays the timeout.

### 10.3 Alpha video (`alpha.rs`)

VP8/VP9 WebM with alpha needs `vp8alphadecodebin` / `vp9alphadecodebin` and `alphacombine`.
When that path errors before preroll, the file is retried with the alpha decodebin ranked `NONE`
and remembered in a 64-entry memo (`alpha_opaque_memoized`). `--probe-video` prints the ranks,
the autoplugged path and the recorded reason. Config key `video_alpha_opaque_fallback`
(live-apply, default on).

### 10.4 First-frame extraction (`src/video_thumbnail.rs`, `src/app/video/first_frame.rs`)

Two paths: a lightweight dimension probe (GStreamer preroll capped at ~1.5 s, or Windows shell
metadata without GStreamer) and a first-frame pipeline (300 ms preroll, accurate seek to 0, up to
3 s for a frame). Since 0.4.3 *every* video tile's first frame goes through the alpha-aware
extractor, which is why a WebM with an alpha track also produces a thumbnail. Both pipelines set
`uridecodebin::force-sw-decoders`, so the per-tile work stays on software decoders: a hardware
decoder per probed file leaves decoder devices and shared-texture handles behind, which is how a
folder sweep exhausted GPU memory. Playback still uses the ranked hardware decoders.

A tile's thumbnail walks its sources in order: OS shell thumbnailer, software GStreamer, then
hardware GStreamer as a last resort — the shell path is the one that answers for a codec no
installed software decoder can handle (HEVC/H.265 on a plain Windows install) and it costs no
decoder device at all. `extract_first_frame_attempt()` aborts the moment the bus reports `Error`
or `AsyncDone`/`Eos` with no prerolled frame, instead of sleeping out the 2.5 s preroll while it
holds a `VIDEO_PROBE_GATE` permit, and it falls back to the pre-seek preroll frame if the seek to
zero fails. A thumbnail returned below `requested_side` is recorded as full resolution, so it
does not re-queue forever as a pending quality upgrade.

A video has two sizes: its **coded** size and the size it should be displayed at. Coded
`1080x1080` with a `9:16` pixel aspect ratio is a `1080x1920` portrait clip, and a phone clip
carries its rotation in the container, not in the frame. Every path that learns a video's
dimensions — `probe_video_dimensions_with_gstreamer`, the Windows shell metadata
(`System.Video.HorizontalAspectRatio`/`VerticalAspectRatio`/`Orientation`), the first-frame
extractor, and `VideoPlayer` (`process_video_sample`, `VideoFrame::display_dimensions`) — applies
PAR and rotation, so masonry slots, thumbnail bitmaps and live playback agree. `draw_manga_item()`
also fits a texture whose aspect ratio diverges from a transient slot rect rather than stretching
it.

Colour is the other half of that parity. The first-frame pipeline downscales **before**
`videoconvert` (a 4K frame is converted once, at thumbnail size), applies `videoflip` from the
container rotation before the frame is measured, and converts NV12 with the exact
BT.601/BT.709/BT.2020 matrix in `first_frame.rs` — the coefficients the `nv12_video` shader and
`d3d12convert` use — instead of GStreamer's CPU `videoconvert`, which reads an untagged HD stream
as BT.601 and darkens it. The HD heuristic is read from the pre-scale dimensions so downscaling to
the tile's side cannot demote a 1080p clip, limited-range (16-235) expansion matches the player's,
and the RGBA caps no longer force `colorimetry=sRGB`, which had added a BT.709→sRGB transfer curve
on top. A thumbnail and the first played frame of the same clip now agree.

### 10.5 Frame queue and reuse (`state.rs`, `player_frames.rs`)

Frames land in a shared `VideoState` with an adaptive queue (4, max 6) and a 16-buffer pool;
stale frames are dropped when a fresher one is available; limited-range (16-235) RGBA is
detected heuristically and expanded in place (`limited_range.rs`, SIMD over 8 channels).

### 10.6 Seek, buffering, sizing (`player_seek.rs`, `properties.rs`)

Local files enable playbin buffering with bounded ring buffers (10 s duration, 50 MiB, 96 MiB ring
max) so short disk stalls do not force a full prefetch. Solo playback passes output bounds so
GStreamer scales toward the viewport instead of decoding full-size frames.

An accurate video seek is a PAUSED decode-through seek, not a plain flushing seek
(`plan_control_seek` → `execute_decode_through_seek`, `player_seek.rs` / `gst_threads.rs`):
pause, arm the downstream `SeekDecodeGate` on the sink-bin ghost pads, flush-seek to the
preceding keyframe (or let the demuxer snap when the container has no index), drop pre-target
video/audio buffers, rewrite the first segment so the target starts immediately, prime the
target frame from the preroll callback, and resume if playback was active. Audio-only files and
pipelines without the gate keep the plain flushing seek, and a post-seek frame is primed so
paused scrubs show the right image.

`pending_resume_after_seek` (`state.rs`) is the resume a decode-through seek owes playback: a
track switch or plain seek that supersedes the seek restores `Playing` while it is set, while an
explicit pause clears it and wins. A shared seek generation (`seek_generation`) is bumped
whenever a seek-enqueuing command is queued (Seek, Restart, track switches, Drop), and every
wait in the gated seek checks it, so an in-flight seek aborts immediately and a rapid drag burst
coalesces onto its last target. Seeks that run synchronously on a caller thread go through
`plan_sync_seek` and the same gate whenever the pipeline has video and the probe is attached.

Keyframe targets come from the container's own index when it has one. `load_seek_keyframes_ns`
(`player_init.rs`) reads Matroska `Cues` (via a `SeekHead` hop, video-track cue times scaled to
nanoseconds) or MP4 `stss` sync samples (presentation times mapped through track edits) once when
the player is created, and `new_with_keyframes` lets a decoder-fallback retry reuse that parsed
index instead of reading the file again. `preceding_keyframe_ns` picks the start point;
keyframe drag previews seek the indexed keyframe directly (an open-GOP Matroska demuxer's
`KEY_UNIT` snap could start mid-GOP on a delta frame), while containers without an index fall
back to the demuxer's snap.

### 10.7 Focus policy in strip/masonry

Videos show thumbnails until focus is warranted; only one tile plays at a time. Masonry autoplays
the hovered video tile, but only after a cheap safety gate clears it
(`masonry_video_playback_block`, `src/app/manga/video_safety.rs`): a lost device, a tile whose
player already failed in this window, or a texture cache over its VRAM budget blocks playback,
and the tile paints an X card (`paint_tile_playback_blocked_glyph`) instead of a play glyph. A
tile that failed to play shows the X alone; the two device/VRAM states also caption it. There is
no size limit on what may play: the decoder that cannot handle a frame is demoted, not the file
rejected. Hover previews also decode at the tile's on-screen size
(`masonry_hover_video_output_bounds`) rather than the adapter maximum: a full-size output surface
costs hundreds of megabytes per hovered video, which is what made sweeping a video-heavy folder
exhaust GPU memory. Long Strip plays the focused video; visible previews keep a RAM-only resume map
pruned by spatial visibility (`src/app/video/resume.rs`); a focused load resumes from the last
preview position and keeps mute/volume when output bounds change. Long Strip keeps focused
playback at source quality and does not restart on zoom.

A file that cannot be decoded at all has to be allowed to *stay* failed. The per-index attempt
count lives in `backoff.rs` and both `request_visible_retry()` and the stall-heal
`RetryRepair::ResetState` preserve it instead of zeroing it — a retry that forgets the failures
it already paid for is an infinite loop for a corrupt file, since every frame that notices the
blank tile asks again. Once `is_retry_settled(index, is_video)` reports the ceiling
(`VIDEO_THUMBNAIL_REVIVE_MAX`) the tile is marked unloadable: it stops spinning, stops respawning
a hover player, and paints the X. A tile the probe gate merely deferred is not settled and keeps
its retries.

A decoder that accepts a stream but never fills the appsink is treated as a decoder failure
during player construction (`src/video_player/create.rs`): when a playing pipeline delivers no
frame within its first-frame grace period (short for a hardware decoder, longer for software),
every decoder that pipeline autoplugged is demoted and the load retried. A hardware demotion
forces the codec's software fallback ahead of the remaining hardware tier; a silent software
decoder is demoted in favour of the next installed software decoder for its codec
(`demote_silent_software_decoder`, `src/video_player/demotions.rs`). The chain therefore walks
D3D12 → D3D11 → software, and openh264dec → avdec_h264 when even the first software decoder
rejects the frame: a level-6 4096×6216 H.264 clip, which the D3D12 decoder reports no frames for
and openh264dec cannot decode, plays through avdec_h264 instead of being refused.

The rank changes a load makes are undone as soon as its pipeline exists, newest first, because
the ranks only steer decoder selection while a pipeline prerolls (`reinstate_demotions_since`).
That keeps one silent file from moving every other file of the same codec onto software decoding
for the cooldown. The decoders a path was found silent on are also remembered for ten minutes
(`SILENT_DECODERS`), so re-opening that file skips straight to the decoder that works instead of
paying each first-frame timeout again.

A stream larger than `HARDWARE_DECODE_MAX_SIDE` (4096) never reaches a hardware decoder at all
(`demote_hardware_decoders_for_load`). `d3d12h264dec` accepts a 4096×6216 level-6 H.264 stream
and then delivers nothing; the attempt itself faults the NVIDIA driver
(`DXGI_ERROR_DRIVER_INTERNAL_ERROR`, 200 MiB of an 11 GiB budget in use, and `VK_ERROR_DEVICE_LOST`
when wgpu draws through Vulkan). That removal is adapter-wide, so it takes the viewer's own device
down — the "crash" was the driver, not the player, and a demotion after the fact cannot undo it.
The gate runs before the first pipeline is built, is scoped to the load by `RestoreDecoderRanks`,
and leaves every source at or below 4096 (4096×2160 included) on its hardware decoder.

Handoffs do not restart decoders. A Long Strip tile's live `VideoPlayer` is moved into Solo and
moved back when Solo exits (`prepare_solo_video_handoff_from_longstrip`,
`capture_solo_video_player_for_longstrip_entry`, `install_manga_video_player_for_path` in
`src/app/video/resume.rs`), keeping position, mute, volume and play state. Masonry and Gallery
cannot hand their pipeline over — its output bounds are the tile's — so the tile-scaled player
stays up as **LQ** while a full-resolution **HQ** pipeline warms off screen and the two swap
picture and audio in a single frame (`start_async_video_load_for_upgrade`,
`poll_staged_solo_video_upgrade`, `src/app/media/solo_load.rs`). The UI never seeks HQ: it stores
the live LQ playhead once a frame into `SoloVideoUpgradeSync` (`src/app/state.rs`), a lock-free
block of atomics holding position, play state, a seek epoch and the cancel flag, and the worker
reads it in `prepare_deferred_solo_video_upgrade` (`src/app/workers.rs`) to preroll HQ paused,
muted and `SOLO_UPGRADE_INITIAL_LEAD_SECS = 0.75` s ahead — so a 4K pipeline that takes seconds to
build still lands ahead of LQ. The staged player then advances one step per frame:
`SoloUpgradePhase::WaitingForTrigger` starts HQ, still muted, once the remaining lead falls to
`SOLO_UPGRADE_STARTUP_LEAD_SECS = 0.045` s, and `WarmingLive` swaps only after HQ has advanced its
PTS or `samples_delivered`, sits within `SOLO_UPGRADE_MAX_DRIFT_SECS = 0.18` s of LQ and is not
buffering; the warmed GPU surface moves onto the solo key with a re-upload fallback and
`rescale_zoom_for_video_dimension_upgrade` keeps the framing. A paused LQ swaps on a frame within
`SOLO_UPGRADE_PAUSED_MATCH_SECS = 0.08` s instead of starting playback, a lead that would run past
the end parks at the loop start and waits for LQ to wrap there, and a user seek bumps the epoch so
HQ is re-prepared on the worker rather than seeked on the UI thread.

Staying on LQ is the approved outcome, so an upgrade that nothing can install is discarded rather
than swapped in paused: leaving Solo, navigating away, a wedged or errored HQ, no live frame within
`SOLO_UPGRADE_LIVE_START_TIMEOUT = 3.5` s, end of stream on a non-looping video, or
`SOLO_UPGRADE_MAX_RESEEKS = 3` re-dispatches all throw the staged player away. A seek-time
`BUFFERING` message cannot pause a pipeline that just went live
(`suppress_buffering_pause_for`). `RIV_DIAG` traces the handoff as `solo-upgrade-staged`,
`solo-upgrade-play`, `solo-upgrade-swap` and `solo-upgrade-worker`. A grid → Long Strip switch evicts
tile-scaled players so the strip rebuilds them at source size while their frames stay visible.

A focused tile load prerolls **paused**. Its first frame is pulled and uploaded while the player
is still paused, and `play_async()` is deferred to the next frame
(`manga_video_pending_play_after_paint`) so GStreamer's live clock cannot advance past the opening
frames during the GPU upload and the vsync wait — otherwise a hovered clip appeared to start a
few frames in, and the play glyph was painted over a video that was already starting. Masonry and
Gallery also repaint every 7 ms like Long Strip, rather than 16 ms.

A retry only counts as progress when it retires a decoder this load has not already tried. Two
software decoders are the case that does not: demoting `openh264dec` forces `avdec_h264` ahead of
it, and demoting `avdec_h264` forces `openh264dec` back, so the pair re-ranks each other forever
while every round rebuilds the pipeline. `MAX_DECODER_ATTEMPTS` caps the loop as well; without
both, a file that no installed decoder can play never finishes its load.

### 10.8 Native-resolution video is bounded per side

The zero-copy path asks the decoder for a surface at the source size and lets the shader scale
it. `d3d12upload`/`d3d12convert` accept a 4096×6216 H.264 stream and then deliver no sample at
all, which turns into a silent preview and a full retry chain; the same file decodes at
2698×4096 through the CPU convert/scale path (measured with `--probe-gpu-play`). Solo, long-strip
and stash previews therefore cap their native-resolution bound at `MAX_VIDEO_GPU_SIDE` (4096):
anything that fits keeps zero-copy at native resolution, anything larger is scaled down for the
GPU. The same bound is what keeps a 25 MP frame from becoming a 101 MiB texture per buffer.

Tile previews reach zero-copy too. `d3d12convert` / `d3d11convert` produce a `BGRA` D3D surface
at the tile's scaled size (`select_zero_copy_backend` no longer refuses an `output_dimensions`
pipeline), so a hovered preview is scaled on the GPU instead of downloaded and re-uploaded; the
system-memory caps stay as the fallback branch. The appsink runs with `qos(false)` — adaptive QoS
let a preview drop frames behind a clock that was already skimming.

A cached D3D shared handle pins the decoder-pool buffer it was opened from, so the handle cache
also evicts by bytes (`MAX_CACHED_HANDLE_BYTES`, 192 MiB per surface) on top of its count ceiling.

A lost wgpu device is now reported rather than silently fatal (`src/app/device_loss.rs`): the
device-lost callback and the out-of-memory uncaptured error write `device-loss.log` beside
`panic.log`, and the frame loop leaves before the next frame uploads through the dead device
(which otherwise panics inside egui-wgpu's staging-buffer path under `panic = "abort"`). The
line now carries DXGI's own verdict (`ID3D12Device::GetDeviceRemovedReason`: a TDR, a driver
fault, or a refused allocation) and the local/non-local VRAM budget at that instant, which is
what separates memory pressure from a hung command.

### 10.9 GPU probes (`--probe-gpu`, `--probe-gpu-play`)

The viewer draws through DX12 on Windows: the instance descriptor requests `Backends::DX12`
(§3.3), so `request_adapter` never has a Vulkan adapter to walk to first. Every video path here
is DX12 code — the zero-copy D3D12 interop, the DXGI memory/removal diagnostics — while GStreamer
decodes through D3D12 regardless; Vulkan is reachable only through an explicit `WGPU_BACKEND`.
The chosen adapter, backend and DX12-ness are logged once as `[gpu]` at startup.

Both hold a DX12 wgpu device open with no window and no input. `--probe-gpu <path|folder>` runs
the tile path per file — shell video dimensions, GStreamer dimension probe, first-frame
thumbnail, mipmapped texture — and reports the step after which the device was lost
(`RIV_GPU_PROBE_THREADS=n` runs them concurrently, like the decode workers). `--probe-gpu-play`
runs the real zero-copy playback path and reports frames delivered, frames imported, and VRAM;
`RIV_GPU_PROBE_OUTPUT_SIDE=native` removes the bound above to reproduce the no-frames case.

### 10.10 Subtitle overlays and exact ASS rendering (`subtitles.rs`, `container_subtitles.rs`, `ass_renderer.rs`)

Text subtitles never go through `playbin`: an external sidecar is parsed in-process, and the
embedded text tracks of a local MKV/WebM/MP4 are extracted sparsely on a background thread
(`container_subtitles.rs`, walking the container structure and seeking over every payload that is
not a subtitle block), so both are in-memory cue lists on the same `stream_time` clock as the
uploaded video frame. Switching tracks or sidecars is a swap of parsed cues, no pipeline write and
no flush seek. The egui overlay in `src/app/video/subtitle_overlay.rs` draws them. Appearance
is customizable in Settings → Video → Subtitles with a live preview (font, size, colours,
opacity, bold/italic/underline, shadow/outline edge, background pill, margin), and track/sidecar
switches are applied on the control thread as cue-list swaps, never as pipeline writes on the
UI thread.

ASS/SSA can additionally be rendered *exactly* (styles, positioning, karaoke) by libass through
GStreamer's `assrender`, behind the **Exact .ASS rendering** toggle (`subtitle_exact_ass`, on by
default). This is a standalone micro-pipeline in `ass_renderer.rs`, driven from the UI thread, and
the main playback pipeline is untouched: `PLAY_FLAG_TEXT` stays off, so zero-copy D3D12 output,
clock sync and 0 ms switching keep working. A transparent RGBA `appsrc` feeds `assrender`, whose
`text_sink` receives the script header as `codec_data` on the caps and one buffer per event, and an
`appsink` returns the composited frame. The canvas is the video size capped at 1920 px on the
longer edge; embedded MKV font attachments are injected as `GST_TAG_ATTACHMENT` samples; a marker
buffer queued behind the events (seen and dropped by a pad probe on `text_sink`) makes the
two-`appsrc` handoff race-free. Nothing is rendered when no event covers the requested time, a
repeated time is served from the frame cache, and a backward seek rebuilds the micro-pipeline.
Every failure (plugin missing, bad header, timeout) is recorded and falls back to the egui
overlay, never to a stalled video.

Matroska attachments are often at the end of the file: the EBML scanner reads `SeekHead` first,
and if it references `Attachments` it seeks there before walking the clusters, so the fonts of
the first ASS cue at `t = 0` are already registered.

---

## 11. Rendering and the GPU shaders (`src/wgpu_shaders/`)

The renderer is `wgpu` 30 through `egui-wgpu`; three WGSL pipelines are registered in the
`callback_resources` of the egui renderer and drawn through `egui_wgpu::PaintCallback` on top of
the normal egui pass. They exist because the UI painter cannot do the job alone: it has one sampler
state per texture, it copies every frame up as RGBA, and it cannot rotate or filter an image with a
windowed kernel.

### 11.1 Image scaling (`scaling.rs`, `scaling.wgsl`)

`paint_scaled_image` replaces the "draw a texture into a rect" call for stills and thumbnails:

- `ScalingFilterMode::{Exact1To1, CatmullRom, Lanczos3, ExtremeMinify, Nearest}` is picked from
  the configured `TextureFilter` plus the actual scale ratio, so 1:1 draws sample exactly, mild
  magnification and up to 4× minification use Catmull-Rom or adaptive Lanczos3, and beyond that
  an 8×8 Lanczos2 (or hardware mipmaps) kicks in.
- Past scale `0.90` minification is mip-trilinear (large static textures, long side > 512, earn
  mipmaps), so large surfaces skip the 121–169 tap Lanczos3 kernel instead of paying it per pixel.
- The uniform carries the **sub-UV crop** (`compute_clipped_sub_uv`, shared with the video
  shaders): the visible part of a zoomed/panned image is a UV rect, so a partially off-screen
  image never uploads or samples anything outside its own rect.
- Rotation and flipping happen inside `apply_rotation_and_flip` in the shader, so a rotated image
  is one draw call instead of a pre-rotation pass.
- Uniform slots are pooled in a persistent buffer (`INITIAL_UNIFORM_BUFFER_SLOTS`) and bind groups
  are cached in an `LruCache` with a stale-pass epoch (`DEFAULT_BIND_GROUP_CACHE_CAP = 128`,
  `BIND_GROUP_STALE_PASS_THRESHOLD = 16`), so drawing thousands of tiles allocates neither a
  buffer nor a bind group per tile per frame.

### 11.2 Video surfaces (`nv12_video.rs`, `d3d_video.rs`)

Both back `VideoSurfaceKey::{Solo, Manga(index), Stash}` with a persistent surface per key, and
`wgpu_shaders::upload_gpu_video_frame` keeps them mutually exclusive: importing a D3D surface
removes the NV12 one for that key and vice versa, and RGBA frames remove both. `GpuVideoSurfaceKind`
is what the draw path asks for to pick the right painter.

- **NV12** (`nv12_video.rs`): the planar `R8Unorm` Y and `Rg8Unorm` UV planes are uploaded as they
  arrive and converted in the shader, with the colorimetry (`VideoColorMatrix`) and range
  (`VideoColorRange`) passed in the uniform so BT.601/709/2020 and full/limited range are one code
  path.
- **D3D zero-copy** (`d3d_video.rs`): a GStreamer `D3D12Memory`/`D3D11Memory` sample carries a
  borrowed NT handle. The shader path imports it with `OpenSharedHandle` into a `wgpu` texture and
  samples it directly, so a 4K frame is never copied to system memory nor re-uploaded. Imported
  handles are cached per surface (`MAX_CACHED_HANDLES_PER_SURFACE = 16`) and, because a cached
  handle pins the decoder-pool buffer it was opened from, by bytes as well
  (`MAX_CACHED_HANDLE_BYTES = 192 MiB`): sixteen handles are nothing at 1080p and 580 MiB at 4K.
  `INFLIGHT_SAMPLE_RING_LEN = 3` keeps a few samples alive so a texture is not released while the
  GPU may still be reading it.

---

## 12. UI, modes and settings

### 12.1 Mode state machine (`src/viewer_mode.rs`)

- `Mode::FloatingSolo(layout)`, `Mode::FullscreenSolo(layout)`, `Mode::Strip(layout)`.
- `MangaLayoutMode::{LongStrip, Masonry, Gallery}` is sticky: it survives solo excursions and
  decides what the next strip entry restores.
- Transitions go through `ModeState::transition(ModeEvent)`, which validates them.
- Helpers (`is_grid`, `shows_preview_video_controls`, `travel_layout`, `is_solo_fullscreen`)
  centralize layout-dependent UI decisions.
- Titlebar return latches (`titlebar_previous_mode`, `titlebar_pending_restore_layout`,
  `force_floating_layout_once`, `pending_fullscreen_layout`, `pending_maximized_layout`) live here
  too. `viewer_mode.rs` only decides; effects stay in `app/`.

### 12.2 Texture uploads (`src/texture_upload.rs`)

`UploadKind` (`StaticImage`, `AnimatedFrame`, `VideoFrame`, `VideoThumbnail`,
`MangaVideoThumbnail`, `StaticThumbnail`, `MangaPage`, `MangaAnimatedFrame`,
`Placeholder(StaticImage|Video|AnimatedImage)`) → `KindRule { filter, gate, meaningful_minify,
navigation_veto, frame_budget_veto }`. Mipmaps only when the texture beats its on-screen size by
`MEANINGFUL_MINIFY_RATIO = 1.15`, minified below the configured min side, and never for
per-frame media. `MAX_UPLOAD_RGBA_BYTES = 256 MiB` and `oversized_payload_reason` reject a
payload before it can cost 2× in `color_image`.

The RGBA → `egui::ColorImage` conversion also lives here (`rgba_slice_to_color_image`,
`rgba_vec_to_color_image`) and is what workers call, so the UI thread only ever hands an
`Arc<ColorImage>` to `upload`; tiled strips take the same path per strip.

### 12.3 Settings (`src/settings_registry/`)

- `table.rs`: `SETTINGS` — 201 entries (including 84 shortcuts), each `Setting { id, key, tab, label, group, help, kind,
  applies, unused, action }`. This is the single declaration of every editable value; `id` equals the
  table index (a new entry renumbers the tail, so `api.rs` ids must move with it) and `group` is the
  card the row is drawn under (e.g. Performance holds `Hardware`, `Decode limits`, `Image scaling`,
  `Caches`, `Animation`; Appearance holds `Theme` and `Masonry`). Deprecated `gallery_*` shortcut keys are
  accepted as read/rewrite aliases for canonical `masonry_*` entries.
- `SettingKind::Int { min, max, slider_only, hard_min }`: `slider_only` is the distinction that
  matters for the decode limits — the slider stops at the documented range, while the box beside it
  and a preset file accept anything above `hard_min`, so `10000` MP really is a 10000 MP limit.
- `types.rs`: `SettingsTab` (`General, Appearance, ZoomScroll, Motion, Autoscroll, Window, Files,
  Image, Video, Performance, Shortcuts`), `SettingKind`, `RowControl`, `SettingValue`, `Applies`.
- `accessors.rs`: generic `value_of` / `set_bool` / `set_num_field` / `set_text` over `Config`.
- The eight `metadata_*` rows (Image tab, left of Video) are plain live toggles building
  `MetadataOptions`; toggling one invalidates the metadata/texture/layout caches (§9.5).
- Off toggles read against their cards in both themes: the off track (`toggle_off_track` /
  `toggle_off_track_hover` in `theme.rs`) is a distinct fill from the card surface with its own
  hover fill — in dark mode it was previously the exact card colour, so an off toggle merged
  into the Settings background. Contrast-ratio tests pin the separation.
- `api.rs`: `get`, `get_num`, `set`, `set_num`, `capture`, `apply_values`,
  `setting_index_for_key`, `settings_search_results`, `app_consequence`.
- `AppConsequence` (`types.rs`) is the live-apply hook: `apply_values` reports which settings need
  the app to do something beyond writing `Config`. Most rows need nothing; the decode limits
  (`DecodeMegapixels`, `LargeDecodeThreshold`, `ParallelLargeDecodes`, `DecodeMemoryGuard`) exist
  because the decoders run on threads without `&Config`, so `src/app/mod.rs` republishes those
  values into the atomics in `image_loader/budget.rs`, `large_decode.rs`, `memory_budget.rs`.
  `texture_cache_vram_limit_mb` and `theme` need one too: the cache budget is applied through
  `MangaTextureCache::set_max_bytes`, and the theme through `ctx.set_theme` plus
  `windows_env::set_window_dark_titlebar`, which the dialogs, Settings viewport and Stash each
  re-sync on every frame they draw. That function writes every switch that decides the native
  frame theme, because Windows honours whichever ran last and none of them alone is enough:
  `SetWindowTheme("DarkMode_Explorer" | "")` for the caption-button glyphs, window menu and
  scrollbar, `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)` for the window's dark-mode
  colours, and `DWMWA_USE_IMMERSIVE_DARK_MODE` (20, or 19 before 20H1) for the compositor's own
  copy of the intent. All three are *hints* Windows re-derives from the system setting, so on
  Windows 11 build 22000+ it also writes the explicit `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` /
  `DWMWA_BORDER_COLOR` from the app's own chrome tones — that is what actually outranks the OS
  theme, and it is the approach VS Code, Terminal and Explorer's dark mode take. `WM_NCACTIVATE`
  is then re-sent (only for a window that has a non-client area) so the bar repaints instead of
  waiting for the next focus change. Two failure modes made the per-frame sync necessary: setting
  only the DWM half left the caption bar on the OS theme whenever the app theme differed from it,
  and latching on the last `(hwnd, dark)` pair let a reused window keep a stale bar. The record is
  checked before any syscall, so a themed window costs one mutex lock, and the repair is
  scheduled from the `WM_SETTINGCHANGE` the app's own wndproc receives — never from a timer.
- `text.rs`: value formatting, section names, and cross-setting guards (e.g. autoscroll min ≤
  max).
- `presets.rs`: render/parse/rewrite of a preset file and the `default.ini` + user preset
  lifecycle in `<config dir>/presets/`. Built-ins are immutable by regeneration; user presets are
  sanitized (`sanitize_preset_name`, reserved names, rename/delete/reset).
- Preset loading is one path (`apply_preset_content` in `src/config/defaults.rs`): parse the
  file, apply its values, then run every legacy binding migration (`migrate_legacy_bindings`).
  `parse_preset_detailed` records which keys the file actually mentioned, so the `reset_zoom`
  upgrade runs only when neither `manga_reset_zoom` nor `masonry_reset_zoom` is present, and it
  appends `mouse_left_double` to a custom binding instead of replacing it. Startup and Settings
  preset loads go through it, and the legacy `config.ini` import calls the same
  `migrate_legacy_bindings` from `parse_ini`. A migrated user preset is rewritten in place
  (never a built-in), so the migrated bindings and new keys persist instead of being re-derived
  on every launch.
- The window itself is drawn in `src/app/settings/` (`modal`, `tabs`, `rows`, `widgets`,
  `presets`, `values`, `actions`) as a **separate egui viewport**, searchable, with live apply.
  The Files tab also carries one action that is not a preset value: **Set as default app**
  re-runs the installer's association registration (`register_supported_file_associations` in
  `src/app/platform.rs` — ProgIds `RustImageViewer.Image/Video/Raw` under
  `HKCU\Software\Classes` plus each extension's `OpenWithProgids`, groups taken from the
  `image_loader` extension constants, then `SHChangeNotify(SHCNE_ASSOCCHANGED)`); the same
  three groups are declared for the installer in `Cargo.toml`'s packager metadata.

Because the table and the accessors are separate, adding a setting means: one entry in
`table.rs`, one arm in `value_of` and one in the matching `set_*` in `accessors.rs` — the settings
window and the presets pick it up without further edits. The legacy `assets/config.ini` does not:
`parse_ini` routes a key only through `INI_ALIASES`, so a setting that should also work from that
file (and from a hand-edited legacy `config.ini` on the way into `presets/user.ini`) needs one more
row there. A key added to the template without that row is silently ignored, which is why the two
are always edited together.

### 12.4 Windowing and transitions

The app distinguishes floating, solo fullscreen, Long Strip and Masonry fullscreen. Transition
state preserved (`src/app/window/fullscreen.rs`, `.../layout_apply.rs`,
`src/app/fullscreen/view_state.rs`): floating size/position, per-image fullscreen view memory
(only after explicit interaction), retained media placeholders, masonry runtime signatures so a
warm cache survives a solo detour, and a titlebar-specific restore path separate from generic
fullscreen toggles. On Windows, native maximize/restore is used inside the transition so it feels
native rather than an instant borderless snap. The `#1` floating view itself is snapshotted on
entry (physical outer centre, inner size, pixels-per-point and exact zoom/target/velocity/offset/
inside-window lock/size cap) and restored on a non-reset exit once the window reaches its target.

The app supports independent secondary viewports (Settings, Stash, and detached confirmation
dialogs). Closing the viewer while secondary windows remain open parks the viewer off-screen
(`windows_env::park_window_offscreen`, which also DWM-cloaks it and gives it the tool-window style
so a display topology change cannot expose it) instead of terminating the process. Reopening a
file or activating an item from Stash instantly restores the viewer (`unpark_window_offscreen`),
re-applies any parked fullscreen camera, or re-enters fullscreen directly if it was closed in
fullscreen (`reopen_into_fullscreen`). The reopen writes the remembered physical rectangle before
any point-based viewport command, since those convert with the scale of the display the window was
parked on, then re-asserts it for `VIEWER_PLACE_FRAMES` because the move crosses displays and the
OS answers with a DPI adjustment. If the window is still cloaked when it is unparked, the startup
reveal state is armed against the target rectangle so the stale parked swapchain frame is never
shown (with its usual timeout fallback). Before parking, queued placements and an in-flight
covered transition are cancelled (`cancel_viewer_placements_for_park`) so nothing drags the parked
window back on screen. Between folder files, floating mode preserves its window position and size
ceiling (`floating_mode_remember_position`).

**Covered transitions.** Every placement that can flash uses one pipeline
(`src/windows_env.rs`, `src/app/window/display.rs`, `src/app/app_loop.rs`): a floating↔fullscreen
toggle in any mode (solo, Long Strip, Masonry, Gallery, titlebar reentry, empty view), a native
maximize/restore, a cross-monitor Win+Shift+arrow hop or DPI change, and a deferred floating
resize. Three parts cooperate:

1. **The cover.** A reusable layered topmost click-through popup (`RustImageViewerResizeGhost`,
   with DWM's frame removed and transitions disabled) stands over the placement. Before the
   rectangle is posted, the app hands over the last presented frame as an opaque top-down DIB
   (`set_pending_cover`); normal placements aspect-fit the whole frame, while a
   Fullscreen → Floating cover crops the solo media quad (fractional edges round inward, clamped to
   the frame) and aspect-fills it into the floating target, centre-cropped to its aspect, so
   fullscreen background bars never enter the cover and the target is filled edge to edge with
   media pixels. A `StretchBlt` failure refuses to store a blank cover. `post_window_rect` queues
   the rectangle as `WM_PLACE_RECT`, which the window procedure applies after the frame has been
   presented; when no screenshot is ready, the handler stands a solid background cover over the
   target instead (`cover_required`).
2. **The cloak.** The main window is DWM-cloaked (`DWMWA_CLOAK`) only after the opaque cover is on
   screen and flushed (`DwmFlush`), and never while startup, exit or the floating zoom stage
   already owns the cloak.
3. **The reveal tracker** (`TransitionCloakState`). A frame counts only when it is final for the
   new layout and the live window rectangle matches the target within 2 px. After
   `TRANSITION_PAINTED_FRAMES = 2` such frames, the tracker flushes, uncloaks the main window
   *underneath* the still-covering ghost, and hides the ghost one painted frame (or the 50 ms
   `GHOST_UNCLOAK_HOLD`) later, so the desktop is never composed between a hidden ghost and a still
   cloaked window. A 250 ms `TRANSITION_CLOAK_CAP` and a generation-tagged `WM_GHOST_DOWN` safety
   timer (500 ms) guarantee a reveal even if the UI thread stalls. Retargeting a rapid
   Win+Shift+Left/Right burst keeps the cover up under a new generation, so a stale timer can never
   take down a newer cover.

All of this is gated on `startup_window_shown`, `startup_window_cloaked`, `IsWindowVisible` and
`DWMWA_CLOAKED`, so none of it runs against a window that has not appeared yet.

**Deferred layouts.** A placement is posted (`pending_viewer_rect`) but the fit is not applied
while the window is still moving: `pending_floating_layout` and `pending_fullscreen_layout` wait
until the content rectangle reaches the target size (2 pt tolerance) or a 120 ms timeout expires.
This keeps the current zoom/render on screen through the resize instead of painting a small
floating picture inside the still-fullscreen window (or a fullscreen-sized frame inside the
shrinking one), and it is what makes a strip → floating exit keep its fullscreen-fit frame. A
floating double-click reset is deferred the same way: the old zoom and pan stay frozen until the
window reaches the fit size, then only the view switches (no second resize). Fullscreen readiness
checks the actual target rectangle (work area when natively maximized; work area for windowed
fullscreen with a visible taskbar; whole display otherwise) *and* the outer window rectangle, not
just the viewport size, so a same-resolution second monitor is told apart. The floating view
snapshot is restored through the same wait, and a maximize restore keeps its anchor when the
titlebar restore arms a floating refit.

**Native maximize/restore.** `request_native_maximize` posts `WM_NATIVE_WINDOW_STATE` with the
target rectangle and an optional park rectangle; the window procedure runs `ShowWindow` inside a
covered call (`CoveredCallGuard` prevents nested covered transitions, `RestoreWriteGuard` keeps
the geometry guard out). A maximized window is parked on its own display first, so
`WM_GETMINMAXINFO` sizes it for the right monitor; a restore lands on the pre-maximize anchor
rectangle instead of an async `OuterPosition` reassert. The same covered path handles the
`WM_SYSCOMMAND` maximize/restore the shell sends (Win+Up's maximize is refused as a chord;
minimize and restore-from-minimized pass through untouched).

**DPI and Win+Shift+arrow.** `WM_DPICHANGED` is answered with one final rectangle computed
*before* winit handles it: the chord anchor's destination display for a floating move, the
destination display's fullscreen/work-area target for a fullscreen move, or the zoom settle
target during a floating zoom session. Every nested placement winit generates is rewritten to that
rectangle in `WM_WINDOWPOSCHANGING` (`force_windowpos_rect`), the physical size from before the
change is restored (Windows keeps the logical size, which would rescale the window), and the
pre-scaled rectangle is never recorded as settled or filled with the background. The shell's own
chord placement is rewritten in the same message pass to the neighbour-display position, so the
visible jump into a seam corner never happens; `WM_GETMINMAXINFO` pins the maximize target to
the display holding the window centre outside a chord and is left to the shell during one, so a
carried maximized window can land on the new display. Settled rectangles, the chord anchor and
the `Win` key stamp keep every later geometry pass from dragging the carried window back, and the
chord watcher re-asserts the carried position if one still does.

**Native drag.** A primary floating drag past the deadzone hands the move to Windows' modal move
loop (`start_native_window_drag` posts `WM_NCLBUTTONDOWN(HTCAPTION)` with signed cursor
coordinates). Inside the loop the compositor owns the window: position-only
`WM_WINDOWPOSCHANGED` steps are kept from winit (no repaint per OS step), `WM_PAINT` /
`WM_ERASEBKGND` are validated away while the window is only translated (a real `WM_SIZE` resumes
them), and `WS_THICKFRAME` is filtered from `WM_STYLECHANGING` so winit cannot restore the sizing
border (and Aero Snap). On exit the settled rectangle is recorded once and the left-button release
winit would have posted is synthesized at the cursor.

**Exit.** `begin_fast_app_exit` calls `hide_all_app_windows_for_exit` first: every top-level
window owned by this process's UI thread is DWM-cloaked and `SW_HIDE`n, followed by one
`DwmFlush`, so no teardown frame reaches the screen. It then sets `should_exit`, cancels the zoom
stage, saves the side windows' geometry and discards runtime work. The exit path owns the cloak
from there; covered-transition cancellation never uncloaks into a visible desktop.

Secondary windows (Stash, Settings) persist positions in physical pixels to prevent DPI scale drift
across mixed-DPI displays, and restore their normal rectangle before maximizing (never writing a
rectangle after maximizing, which fought the maximized frame).

A next/previous media swap in floating solo that changes the client size arms one pre-distort frame (`apply_floating_layout_for_media_swap`, `arm_floating_resize_pre_distort`, `draw_floating_resize_pre_distort_frame`): the new media fills the old-client surface media-only and the native rectangle is written before Present, so the compositor's non-uniform scale into the new client lands exactly on the media's target aspect and the next frame's resized surface paints the same geometry. This replaces the visible one-frame stretch of the media/old surface without an extra frame or any CPU rescale, and chrome returns on the next frame at the new size. `floating_center_stable_outer_pos` places that resize around the window's centre (navigation swaps and zoom-resize alike) instead of anchoring the new inner size at the old top-left corner, so a window that was never dragged stays centred on its display. The pre-distort frame is skipped while a cover, a deferred layout, a native move, the zoom stage, a retained placeholder or a hidden/startup window owns the frame, so it only ever compensates the ordinary media swap.

File actions that leave the process (`src/app/files/location.rs`) share one path each:
`reveal_path_in_file_explorer`, `open_path_in_default_app`, and
`open_path_with_shell_dialog` (`SHOpenWithDialog`, `OAIF_ALLOW_REGISTRATION | OAIF_EXEC`,
modal to the viewer HWND). The picker is a shell dialog owned by the viewer, so
`open_with_dialog_for_path` leaves fullscreen first and parks the path in
`pending_open_with_path`; `drive_pending_open_with` retries it each frame until the window is back
(`OPEN_WITH_FULLSCREEN_EXIT_FRAMES = 3` maximum).

### 12.5 Input

- `src/app/input/input.rs`: `handle_input` and `draw_controls` (the whole chrome).
- `src/app/input/bindings.rs`: binding evaluation (`action_binding_triggered`, `_down`,
  `binding_held`, mouse variants, autoscroll axis speed).
- `src/app/input/actions.rs`: `run_action` and the pan/zoom/goto-file action helpers.
- `src/app/input/shortcuts.rs`: priority layers — video playback, then marked files, then
  page-repeat for manga.
- `src/app/files/shortcuts.rs`: global file-action shortcuts (mark, rename, delete, copy/paste).
- `src/config/bindings.rs`: `InputBinding`, the binding token model (held modifiers plus a key,
  a mouse button with a click count, or a wheel axis), so `ctrl+shift+a`,
  `shift+mouse_middle_triple`, `ctrl+scroll_left` and `ctrl+shift+alt+scroll_up` parse, match and
  round-trip through the preset file alike. Plain/Ctrl/Shift wheel tokens keep their dedicated
  variants; every other combination is `ScrollWithModifiers(ScrollDirection, ShortcutModifier)`.
  Panning is split on the same rows: the drag actions (`pan`, `manga_pan`,
  `masonry_pan`) keep only mouse-drag panning, while per-direction actions (`pan_up`/`pan_down`/
  `pan_left`/`pan_right` and the manga/masonry equivalents) hold their wheel and key bindings.
- `src/app/input/numpad.rs`: physical numpad state from the Windows keyboard hook. egui maps
  winit's numpad keys onto their main-keyboard `egui::Key`s, so shortcut matching reads this
  snapshot to tell `numpad1` from `1` (and the NumLock-off navigation keys apart too).
- Capture Input (`SettingsCapture` in `src/app/state.rs`, driven by
  `src/app/settings/row_menu.rs`): armed from a row's scan button or its right-click menu, it
  owns the dialog while open and suppresses every other app shortcut. It polls in event order
  (keys, wheel, Mouse Area clicks), folds held ctrl/shift/alt into the captured token (wheel
  included: `alt+scroll_up`, `ctrl+shift+scroll_left`, …), settles
  single/double/triple clicks over egui's own 300 ms / 6 px threshold, and only completes a key
  binding after every held modifier is released. Clicks are ignored for
  `CAPTURE_START_GRACE_SECS = 0.25` after arming so the click that opened the modal cannot bind
  itself, and the result is committed with check, cleared with rotate-ccw, or dropped with x.
  egui's built-in `Ctrl+Q` quit and `Ctrl+Plus`/`Ctrl+Minus`/`Ctrl+0` zoom shortcuts are disabled
  app-wide, so they cannot shadow a captured chord.
- `wheel_steps_from_input` (`src/app/input/shortcuts.rs`): both wheel axes share one
  normalization and one set of action bindings. Each axis has a power multiplier, a per-event
  step cap and trackpad points per tick (`scroll_*` settings), `invert_*_scroll` flips the
  interpretation only, and every event is split into all eight ctrl/shift/alt buckets per axis
  (`WheelSteps::y_for`/`x_for`), so multi-modifier wheel bindings match exactly like plain ones.
  `scroll_left`/`scroll_right` are bound and handled exactly like `scroll_up`/`scroll_down`.
  Discrete actions fire once per physical detent, not once per frame of egui's smooth-scroll tail.

Priority order in `handle_input`: skip everything when the window is not focusable or a modal /
file menu is open → global marked-file shortcuts → Ctrl-primary mark → video priority → normal
bindings.

### 12.6 Overlays and seekbars

- `src/app/video/seekbar.rs` (`draw_webp_fps_controls`), `seek_mode.rs` (drag-seek gesture and
  the main video seekbar), `src/app/media/gif_seekbar.rs` / `webp_fps.rs` (animated media),
  `src/app/manga/video_controls.rs` (strip/masonry video controls and seekbars).
- `update_bottom_overlays_visibility` (`src/app/video/tracks.rs`) decides what is on screen per
  frame; `pointer_over_shortcut_blocking_ui` (`src/app/ui/overlays.rs`) keeps shortcuts from
  firing under the pointer; the wheel guard (`MEDIA_SLIDER_WHEEL_GUARD_DURATION = 500 ms`) keeps
  a slider drag from being stolen by a zoom action.
- `latch_bottom_overlays_hidden` (`src/app/ui/overlays.rs`) runs on every mode transition
  (`mode_transition`) and on `toggle_strip_mode`: a switch must not reveal the overlays by itself,
  so the pointer position that triggered it is remembered and `update_bottom_overlays_visibility`
  keeps the seekbar, the layout-mode stack and the zoom HUD down until the pointer leaves that
  spot. Video loads do not open the seekbar either — only hover and interaction do.
- Audio/subtitle popups are in `src/app/video/tracks.rs`; external subtitle discovery matches the
  video stem (`external_subtitle_options_for_video`).
- Pointer menus are constrained above the bottom seekbar while it is visible
  (`bottom_seekbar_occupancy` / `menu_available_rect` in `src/app/ui/menu.rs`, keyed on the
  `show_video_controls` latch in both Solo and strip), so a menu clicked near the bottom edge
  moves up instead of sliding under the bar.
- A committed video seek is served by `position()` (`src/video_player/player_seek.rs`) until a
  real query lands near the target (or 2.5 s pass): while the pipeline flushes and prerolls,
  raw queries answer 0/nothing, which flashed the Solo and strip seekbar thumbs to the left
  edge for a few frames after every release/click. Animated-image seekbars seek synchronously
  and are unaffected.
- Loading spinners take priority over tile play glyphs, including while an async animation
  prep is in flight (`manga_anim_preps` counts as loading in `src/app/manga/draw_item.rs`).
  Tile play glyphs fade with `manga_play_button_opacity` (Settings → Appearance → Play button,
  default 33%).
  The animated-image play/pause transport reuses the video transport icon
  (`video_control_icon_button`), Solo and strip alike.
- Solo Fullscreen / Floating Solo failure view (`src/app/ui/draw_image.rs::draw_solo_media_error`):
  the centered `X` plus the real decode/playback text, verbose and selectable, with a Copy button
  — the missing-GStreamer notice is reserved for when GStreamer genuinely is not installed. The
  card is a `ScrollArea` with its own `solo_error_panel_rect`, and that rect is what splits input:
  inside it left-click select, drag-select, wheel scroll and Ctrl+C belong to the text, while
  right-click still runs the normal Solo zones (center back/fullscreen, outer 1/9 previous/next,
  Ctrl+right-click file menu). Without the rect, the card would swallow the navigation the rest of
  Solo provides.

### 12.7 Stash and marked files (`src/app/stash/`, `src/app/files/marks.rs`)

- Dedicated secondary native viewport (`STASH_WINDOW_TITLE = "Stash"`).
- Pinned tile gaps and fixed tile sizing ensure stable geometry without grid jumping during resize.
- Multi-select (rubber-band drag, click selection, Ctrl+A), context menu actions, and chips.
  The menu is a list of `StashMenuEntry` values (actions plus separators), so `Open File Location`,
  `Open in Default App` and `Open With...` form their own group. The delete action is labelled
  **Remove from Stash** (`StashAction::DeleteFromStash`).
- Command-bar buttons show their hover text *above* the button (`stash_toolbar_tooltip`), where the
  default placement would sit under the pointing-hand cursor; the bar reserves
  `STASH_COMMAND_BAR_TOP_MARGIN = 36` pt at the top so the card fits inside the viewport, and the
  helper mirrors the text into the accessibility description/label.
- Full keyboard navigation: arrow keys navigate the grid, `Enter` opens the selection in the viewer
  in-place (preserving current view mode), `Delete` removes items from the stash, and `Esc` deselects
  or dismisses dialogs.
- Early hover preview cards and a collapsible details column with dimension-capped decode
  (`src/app/stash/details.rs`).
- Accepts external drag-and-dropped files.
- Persisted to `%APPDATA%\rust-image-viewer\` across sessions (`src/app/stash/store.rs`).

### 12.8 File mutations, confirmation dialogs, and undo/redo (`src/app/history.rs`, `src/app/dialogs/`)

- Detached, vertically resizable modal viewports for destructive file operations: delete confirmation,
  rename confirmation, and undo/redo confirmation (`src/app/dialogs/confirm.rs`, `history.rs`, `window.rs`).
- Handles native titlebar close buttons, `Esc` to cancel, and `Enter` to confirm.
- In-memory undo/redo stacks (`undo_history`, `redo_history`) bound to `Ctrl+Z` and `Ctrl+Y`.
- Actions supported: `DeleteToRecycle` (verifies items remain in the Recycle Bin before undoing restore),
  `DeleteFromStash`, and `Rename`.

### 12.9 Floating scroll zoom (`src/app/floating_zoom.rs`, `src/app/window/floating_zoom_driver.rs`, `src/windows_zoom_stage.rs`)

Wheel zoom in the floating window cannot go through egui: resizing the real window per frame both
flashes and races the compositor, so the gesture runs on a **native layered overlay** and only the
final state is handed back. Three files, one pipeline:

1. **Math** — `FloatingZoomState` (`src/app/floating_zoom.rs`) is the whole geometry of a gesture.
   - `centre` is captured once at gesture start and never re-read from a rounded window rect, so
     repeated notches cannot drift the window.
   - `toward_w` accumulates notches; `drawn_w` chases it through an exact analytical critically
     damped (`zeta = 1.0`) spring in *log* width space (`FLOATING_ZOOM_SPRING_OMEGA = 30`), so
     motion is `C^1`, framerate-independent, and never overshoots.
   - `per_notch = config.zoom_step ^ 13` (`FULLSCREEN_EQUIV_FRAMES_PER_NOTCH`): one Windows 3-line
     notch feeds egui's `smooth_scroll_delta` for 13 frames at 60 Hz, so floating and fullscreen
     zoom feel identical.
   - **Stage 1** grows the window from its fitted size up to `cap_w` (fit-to-monitor, or the locked
     window size when `floating_zoom_inside_window_locked`); the picture rect is a cover-fit, so
     there are never black bars.
   - **Stage 2** starts past `cap_w`: window and picture grow together and zoom is cursor-anchored
     (`anchor`, clamped into the window) with free pan. Zooming back below the `cap_w + 25%`
     home-return zone telescopes `pan` back through `home_share`, arriving at `(0, 0)` exactly at
     `cap_w` — the reverse gesture retraces the forward one instead of jumping home.
   - Window rects quantize *outward* around the captured centre, which is what makes fractional DPI
     scales and odd sizes free of 1 px wobble.
2. **Stage window** — `ZoomStageWindow` (`src/windows_zoom_stage.rs`) is one reusable
   `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` popup kept above `main_hwnd`, with DWM
transitions disabled. It ignores `WM_DPICHANGED`: its rectangles are always placed in physical
pixels, so letting the default procedure apply the OS-suggested rect would misplace or resize it
across mixed-DPI monitors. Pixels are
   produced by a rayon-parallel 32.32 fixed-point bilinear resampler (`resample_rgba_to_bgra`) into
   a premultiplied-BGRA DIB, then committed **atomically** with `UpdateLayeredWindow`. The DIB is
   bucketed to 256 px capacity steps (`dib_capacity_bucket`), so a resize burst reuses one kernel
   allocation; pixels outside the picture rect are filled with the background colour, so free pan
   never smears edge columns. Since 0.5.5 the resampler works from a cached L3-resident
   2×-target proxy (capped 2560 px, built once per source buffer), and a pure pan repositions
   the DIB without resampling. Commits are paced to the compositor through
   `dwm_composition_refresh_count` (`DwmGetCompositionTimingInfo().cRefresh`) with `dwm_flush` as
   fallback, so the stage never outruns VSync and never halves the refresh rate.
3. **Driver** — `FloatingZoomSession` (`src/app/window/floating_zoom_driver.rs`) runs each frame from
   `app_loop` between texture update and layout. Entry (`handle_floating_wheel_zoom_stage`) requires
   `is_floating_zoom_stage_eligible` (solo, not fullscreen/maximized, no modal/menu/resize/pan/seek,
   no rotation, source pixels available); it places the stage, commits frame 0 **before** cloaking
   `main_hwnd` (a zoom-out otherwise shows a 1-frame hole) and cloaks it only after one composition.
   From then on the real window is invisible and egui skips its layout (`skip_cloaked_zoom_travelling`).
   - `Travelling`: step the spring, resample, commit. Wheel deltas are consumed from Win32 directly,
     not from egui, so a burst can never be replayed twice. The app also keeps painting the frozen
     solo media at the frozen `zoom`/`offset`/flip into `main_hwnd` (`paint_solo_media_only`), so
     both flip-discard backbuffers hold the picture instead of the clear colour if DWM exposes the
     cloaked window during a cloak/MPO/G-Sync transition; only existing textures and GPU surfaces
     are read (a failed GPU video paint falls back to the existing `video_texture`). When the
     spring rests, a 60 ms `FLOATING_ZOOM_SETTLE_GRACE` keeps the session open and the repaint
     scheduler idles through it, so rapid scroll bursts pay no cloak/uncloak cost while a settled
     static image costs no resamples.
   - `Settling`: convert to exact `(zoom, offset)` (`to_eframe_state`, cover-fit aware, so the
     handoff is 0 px), resize and reposition `main_hwnd` under the stage, wait for 2 matching
     client sizes (or 150 ms), then uncloak → `dwm_flush` → hide stage → hand off input. Ordering
     matters: the stage must leave the screen before any message can land on it. The reveal is
     gated on the live client size, renderable media and painted frames, with the soft/hard
     settle timeouts as fallbacks; a key interrupt freezes the spring, syncs the view and takes
     the same path. A `WM_DPICHANGED` triggered by the settle is answered with the zoom's target
     rectangle (`set_zoom_settle_target_rect`), never a stale chord or settled rectangle.
   - **Input handoff** is the part that makes the feature feel finished. `zoom_hwnd` queues
     primary/secondary/middle/X-button events; on reveal they are replayed exactly once in one of
     seven resolved shapes (`handoff_zoom_stage_inputs`): direct or split double-click
     (`FloatingPrimaryDoubleClickState` unifies stage and window clicks, `double_click_grace_period`
     plus a 12 px radius), direct or split right-click, Mouse4/Mouse5, middle-click autoscroll, and
     a still-held primary press handed to resize/move/pan. A pending key press freezes the spring
     first (`prepare_floating_zoom_stage_for_input`) so keyboard actions run on the zoomed state
     instead of being overwritten by the driver later in the frame. `sync_main_window_cursor_pos`
     sends a 1 px-nudged then exact `WM_MOUSEMOVE` *synchronously* because winit deduplicates a
     repeated cursor position and would otherwise leave egui's pointer at `None` after the stage
     disappears.

Guards worth remembering: `floating_zoom_settled_zoom` stops autosize from snapping the window back
over a just-settled zoom, `floating_drag_threshold_crossed` applies a 4 px deadzone before a floating
drag moves the window (past it a primary drag hands the move to the native move loop, §12.4),
`pan_last_cursor_phys` keeps panning smooth when the pointer leaves the window,
and the stage is cancelled (`cancel_floating_zoom_stage_immediately`) on exit paths and media changes.
30 unit tests in `src/app/floating_zoom.rs` cover the spring, quantization, home-return telescope and
double-click resolution; 2 in `src/windows_zoom_stage.rs` cover the DIB capacity bucket.

The reveal is what removed the black flash a phase-1 resize used to show. `main_hwnd` is uncloaked
*under* the still-opaque stage rather than being resized behind a cloaked window, and the stage only
hides once `FLOATING_ZOOM_UNCLOAKED_REVEAL_FRAMES = 2` matching frames have been presented (with
`SurfaceConfig::LOW_LATENCY`, presenting frame 2 guarantees frame 1's GPU work retired). The
`Settling` step is a pure function, `evaluate_floating_zoom_settle`, so the ordering is unit-tested:
wait cloaked → uncloak under stage → wait for presented frames → reveal, with a 150 ms soft
`FLOATING_ZOOM_SETTLE_TIMEOUT`, a 500 ms `FLOATING_ZOOM_SETTLE_HARD_TIMEOUT` that forces a reveal
with a `DwmFlush`, and a key-interrupt path that keeps the stage up for one more painted frame when
a shortcut resets the zoom mid-settle.

Setting `RIV_ZOOM_TRACE=1` in the process environment appends every state transition of this
pipeline to `.tmp/zoom-trace/state.log` beside the executable: entry success or failure reason,
settling starts with their reason, the uncloak under the stage, each reveal branch, key-interrupt
reveals and cancels, each with numeric rectangles, counters and phase names (never paths or
names). It is the trail that separates "the stage never committed" from "the main window was not
ready when the stage left".

### 12.10 Auto-update (`src/updater.rs`, `src/app/update.rs`)

A check is one `GET` of `https://github.com/<owner>/<repo>/releases/latest/download/version.txt` —
GitHub's own stable alias for an asset of the newest release — so there is no API query, no JSON to
parse and no rate limit to spend. `WinHTTP` does the request (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`,
5 s/10 s timeouts); the response is stripped of one leading `v`/`V` and parsed by
`parse_version` (three decimal components, pre-release suffixes rejected).

- `request_check` is guarded by `CHECKING`, and the UI only schedules it on
  `check_interval` (the user's `update_check_interval_hours`, default 6 h) with `check_for_updates`
  on. The interval survives restarts: `note_check` stamps `state.ini` with `last_update_check_unix`
  before the request, and `next_check_at` turns that stamp into the next deadline, so a relaunch
  inside the interval asks GitHub nothing. The manual **Check now** in Settings → General → Updates
  asks immediately and restarts the interval. A found release is stored in `OFFER`; nothing else
  happens until the chip is clicked.
- The installer is **variant-aware**. `InstallVariant::{ModernBundled, ModernSeparate,
  LegacyBundled, LegacySeparate}` maps onto the four names the packager produces, and the running
  variant is read from the build itself: `riv_legacy_build` (set by `build.rs` from the
  `target-cpu`) and the presence of the `gstreamer` folder the bundled installer drops beside the
  exe. An AVX2 copy never offers a legacy installer, and a bundled copy never offers one that would
  rip the runtime out.
- The download writes to `%TEMP%\rust-image-viewer\rust-image-viewer-setup.exe` and is only
  handed on when it is at least `MIN_INSTALLER_BYTES = 256 KiB` and starts with `MZ`, so a truncated
  or error-page response is refused instead of executed (`finish_download`).
- No process is spawned from a worker: a finished download lands in `READY`, and `poll_updates` on
  the UI thread starts it and closes the viewer so the installer can replace it. The file that was on
  screen travels with it: `poll_updates` hands `current_media_path()` to `run_installer`, which passes
  it raw as `/R="<path>"` (only the value is quoted — `${GetOptions}` ignores an option that sits
  inside a quoted argument), and `.onInstSuccess` starts the new exe with that value as its path
  argument. A bare `/R` still restarts with no path, and because the value is the installer's own
  argument it survives the UAC re-launch a per-machine install makes. Layout, zoom and folder position
  are not carried: the relaunched copy opens the file as any single-file launch does.
- The chip is sized from its own label (`update_chip_size`: the dot's inset, its gap and the
  same `UPDATE_CHIP_PAD = 11` pt on both ends), and the title-bar cluster reserves exactly that
  width before layout, so an offer appearing never reflows the window buttons and the pill never
  carries dead space. `update_chip_rect` centres it on the bar rather than on the cluster, which
  is laid out from a rect inset below the bar's top edge, and the label's glyphs are centred on
  the dot instead of on the galley box's descender space.

---

## 13. Observability

### 13.1 Metrics overlay (`src/perf_metrics.rs`, `src/app/manga/visible_index.rs`)

`hdrhistogram` windows give p95 for `Metric::{LoadMediaAsyncMs, MangaDecodeQueueWaitMs,
MangaDecodeWorkerMs, MangaDecodeResizeMs, MangaUploadPassMs, MangaUploadTextureMs,
MasonryLayoutRebuildMs, MasonrySpatialRebuildMs, MangaVisibleQueryMs, MediaIndexLookupMs, ...}`
plus counters (`DecodedImageCacheHit/Miss`, `MangaVisibleQueryRtree/Linear`,
`MangaRetryEnqueued/Rejected/StallHeal`, `SoloImageTextureCacheHit/Miss`, ...). `show_fps`
turns the overlay on, `show_fps_update_interval_ms` throttles it, and it can anchor to the
primary monitor refresh rate. `FPS_IDLE_RESET_AFTER_MS = 350` resets the smoothed value after
idle.

The strip/masonry section adds the screen-priority queue as `SQ queued/dropped/re-keyed`
(`MangaLoader::screen_priority_stats` → `work_queue::QueueStats`), which is the counter that says
whether the policy is working: Q rising during a fling, D rising with it, and R meaning queued work
was re-ordered rather than thrown away.

### 13.2 Diag forensics (`src/diag.rs`)

Opt-in through `env.local` beside the exe (a portable switch, since Explorer passes no env):

```
RIV_DIAG=1
RIV_DIAG_DIR=logs            # relative to the exe
RIV_DIAG_FRAME_MS=16         # slow-frame threshold
RIV_DIAG_HANG_MS=2000        # hang threshold
# RIV_MANGA_TRACE=1
```

Also `RIV_LOG` (tracing filter, with `RUST_LOG` as fallback) and `RIV_PUFFIN`. When disabled,
each call site pays a cached `bool` load and nothing else.

`RIV_FS_TRACE=1` (process environment) writes a windowing transition trace to
`<exe>/.tmp/fs-trace/state.log`: every rectangle the window was given and in what order, its
visibility and Z-order, and what the frames around it were laid out for (`ghost` cover
prepared/shown/dropped/hidden, `place` posted placements and native maximize, `maximize`, `style`,
`erase`, `state`, `watch`). The `RIV_DIAG=1` trace (`diag::trace`) carries `chord` placement
redirects/settles/re-asserts, the new `drag` move-loop start/exit/cancel and style filtering,
`rect` DPI targets, `icon` and `frame-theme`. `RIV_FS_AUTOTOGGLE=1` is the driver that toggles
fullscreen by itself for that trace. `RIV_ZOOM_TRACE=1` does the same for the floating zoom stage
(§12.9).

Diagnostics provide: stage segments per frame (`update`, `input`, `texture`, `draw`, `schedule`,
`present`), breadcrumbs, counters (`Counter::{Frames, SlowFrames, GstProbes, ProbeWaits,
ProbeTimeouts, DimAttempts, DimChunks, DimParked, DimFlushed, DimDropped, AlphaFallback}`), a
1-Hz summary, a watchdog that dumps a hang snapshot (`RIV_DIAG_HANG_MS`, tick 250 ms, repeat
2 s), a 32 MiB log file with the last 3 kept, and the panic report hook
(`%TEMP%\rust-image-viewer\panic.log`).

Video work has its own traces under the same switch, written through `trace_lazy` so a disabled
session pays nothing for the formatting: which source answered a thumbnail (shell, software,
hardware) and how long each attempt took, the preroll/seek/first-sample timings of a hover
player, frames delivered versus frames imported, and the rule that blocked or deferred a tile's
playback. That is the trail that separates "the decoder is slow" from "the gate never let it
start" in a folder of mixed codecs.

A GPU death gets its own trail even with diagnostics off (`src/app/device_loss.rs`): the first
uncaptured error of kind `DeviceLost` or `OutOfMemory` writes `%TEMP%\rust-image-viewer\device-loss.log`
with DXGI's `GetDeviceRemovedReason` (TDR / driver fault / refused allocation) and the local and
non-local VRAM budget and usage, sets a flag the frame loop checks before drawing, and logs
`[gpu]` adapter/backend details once at startup. That file is what separates "the driver went away"
from "the app leaked VRAM".

`--probe-video`, `--probe-gpu` and `--probe-gpu-play` turn the sink on themselves and run headless
(§10.9), because a `windows_subsystem = "windows"` binary launched from Explorer has no console.

### 13.3 Regression checks

`cargo test` (unit tests in `src/app/tests.rs`, `src/manga_loader/tests.rs`,
`src/settings_registry/tests.rs`, `src/config/tests.rs`, `src/metadata_cache/tests.rs`,
`src/image_loader/tests.rs`, `src/video_player/tests.rs`) plus the runtime overlay. There is no
active Criterion harness; `benches/` is present but empty.

---

## 14. Performance catalogue

| Technique | Where | What it does |
| --- | --- | --- |
| Delay-loaded GStreamer DLLs | `build.rs` | Maps video DLLs only on first video use |
| Metadata-first open | `src/metadata_cache/`, `src/app/media/load.rs` | Dimensions before decode |
| Latest-only coordinators | `src/app/workers.rs` | A newer request cancels the older one |
| Directory index LRU | `src/media_index.rs` | No rescan per navigation step |
| Persistent dimension cache | `src/metadata_cache/` | No repeated header probes |
| Solo decoded-image cache | `src/app/cache_state.rs` | Warm back/forward navigation |
| Directional prefetch | `src/manga_loader/prefetch.rs` | Work follows the scroll direction |
| Screen-priority decode queue | `src/work_queue.rs` | On-screen tiles always start first |
| Off-screen work dropped | `src/manga_loader/prefetch.rs` | A fling stops paying for what it left |
| Urgent visible retries | `src/manga_loader/retry_visible.rs` | On-screen tiles jump the queue |
| R-tree viewport queries | `src/manga_spatial.rs` | Visibility work stays sublinear |
| LOD side buckets | `src/manga_loader/constants.rs` | No reload churn on tiny zoom deltas |
| Upgrade hysteresis | `src/app/manga/lod.rs` | Tiles do not oscillate between sizes |
| Masonry refine pass | `src/app/manga/masonry_lod.rs` | Sharpening waits for motion to settle |
| Selective mipmaps | `src/texture_upload.rs` | Only when minification is meaningful |
| Adaptive upload budget | `src/app/manga/mailbox.rs` | Upload bursts cannot cause stutter |
| Video probe gate | `src/manga_loader/probe_gate.rs` | Bounded concurrent pipelines |
| Revive windows | `src/manga_loader/revive.rs` | A failed thumbnail costs no retry budget |
| Adaptive video frame queue | `src/video_player/state.rs` | Fresher frames, bounded memory |
| Buffer pool reuse | `src/video_player/state.rs` | No per-frame allocation churn |
| GIF sliding window | `src/image_loader/gif_decode.rs` | Bounded RAM on huge GIFs |
| Configurable megapixel ceiling | `src/image_loader/budget.rs` | 256 MP default (up from a fixed 64 MP) keeps huge photos opening |
| Oversized-decode permit gate | `src/image_loader/large_decode.rs` | Above the threshold, rayon-yielding permits bound peak RAM |
| Available-RAM decode guard | `src/image_loader/memory_budget.rs` | One `GlobalMemoryStatusEx` refuses a decode that would thrash the pagefile |
| Animated WebP streaming | `src/image_loader/webp_stream.rs` | First frame now, rest later |
| Off-thread cache writes | `src/metadata_cache/writer.rs` | File I/O off the frame path |
| Hidden cloaked media start | `src/app/bootstrap.rs`, `src/app/window/startup.rs` | No startup flash, valid window rects |
| Async folder-jump scan | `src/app/folder/loading.rs`, `src/media_index.rs` | A folder jump never lists the directory on the UI thread; the old folder stays rendered and the scan is cancellable |
| Frozen media paint during zoom travel | `src/app/ui/draw_image.rs` | Both swapchain backbuffers keep the picture across a cloak/MPO/G-Sync transition |
| Deferred layout waits | `src/app/window/fullscreen.rs` | The fit applies at the target size, so no mis-sized frame is painted mid-transition |
| Native move-loop paint suppression | `src/windows_env.rs` | A drag runs at the display's refresh rate without a full frame per OS move step |
| Covered transitions (opaque ghost + DWM cloak) | `src/windows_env.rs`, `src/app/window/display.rs` | No desktop or background frame on any placement, resize or toggle |
| Native move loop | `src/windows_env.rs`, `src/app/window/drag.rs` | Dragging follows the compositor at display refresh, not the app frame rate |
| Final-rect DPI placement | `src/windows_env.rs`, `src/window_geometry.rs` | One placement per cross-monitor hop: no visible jump or double rescale |
| Layered floating zoom stage | `src/windows_zoom_stage.rs`, `src/app/floating_zoom.rs` | Zero-flicker zoom: no window under compositor racing the picture |
| Capacity-bucketed DIB reuse | `src/windows_zoom_stage.rs` | One kernel bitmap allocation per scroll burst, not per frame |
| VSync-paced layered commits | `src/windows_zoom_stage.rs` | Stage never outruns or halves the monitor refresh |
| Cloaked-while-travelling frame skip | `src/app/app_loop.rs` | Invisible window costs no egui layout during a zoom |
| Settle-grace repaint slices | `src/app/app_loop.rs` | Scroll bursts avoid cloak/uncloak stalls; static images idle |
| Lazy CJK font load | `src/app/window/startup.rs` | Large fonts only when needed |
| Reactive idle rendering | `src/app/app_loop.rs` | No idle repaint |
| Centralized texture reuse | `src/texture_upload.rs` | One filter/mipmap/handle policy |
| WGSL GPU texture scaling | `src/wgpu_shaders/scaling.rs` | Sub-UV crop, rotation, flip, and Catmull-Rom/Lanczos/nearest filter on GPU, with pooled uniforms and a cached bind group per texture |
| NV12 WGSL video shader | `src/wgpu_shaders/nv12_video.rs` | Uploads planar Y + UV planes directly and converts BT.601/709/2020 on GPU |
| D3D12/D3D11 zero-copy shared GPU textures | `src/wgpu_shaders/d3d_video.rs`, `src/video_player/{d3d12.rs, d3d11.rs}` | Imports GStreamer shared NT handles directly into `wgpu` DX12 with handle caching and sample retention |
| Vertical manga tiling | `src/manga_loader/tiling.rs` | Splits tall strip images across max-GPU-side tile textures |
| Off-UI `Color32` pixel conversion | `src/texture_upload.rs`, `src/manga_loader/tiling.rs` | Builds `egui::ColorImage` buffers on worker threads instead of the UI thread |
| Native C `libwebp` decode scaling | `src/image_loader/webp_native.rs` | Decodes & downscales static WebP directly inside `libwebp` |
| Embedded EXIF thumbnail fast-path | `src/image_loader/exif.rs` | Extracts IFD1 JPEG thumbnails (cap 512 px, 512 KiB) for low-side LOD loads instead of decoding the full JPEG |
| Dedicated below-normal decode pool | `src/manga_loader/ctor.rs`, `types.rs` | 1-6 threads that cannot starve thumbnails on the shared rayon pool |
| Background large-buffer drops | `src/manga_loader/types.rs` (`defer_large_drop`) | `VirtualFree` of a decoded frame runs off the UI thread |
| ISO-BMFF nesting guard | `src/video_player/container_guard.rs` | Refuses a stack-overflowing container before a pipeline exists |

---

## 15. Third-party crate map

### 15.1 UI, runtime, diagnostics

| Crate | Role |
| --- | --- |
| `eframe` | Application shell, renderer integration, viewport commands |
| `egui` | Widgets, input, texture handles, geometry, custom title bar |
| `egui-wgpu` | `egui` `wgpu` renderer integration (`RenderState`, `WgpuConfiguration`, `PaintCallback`) |
| `egui_extras` | SVG/icon loaders for `include_image!` |
| `wgpu` | GPU abstraction; on Windows the viewer requests the DX12 backend only, and Vulkan is reachable only through an explicit `WGPU_BACKEND` |
| `tokio` | Shared background runtime, OS-thread fallback |
| `tracing`, `tracing-subscriber` | Structured runtime diagnostics |
| `puffin` | Optional profiling scopes (`RIV_PUFFIN`) |
| `mimalloc` | Optional global allocator feature |

### 15.2 Image, animation, resize

| Crate | Role |
| --- | --- |
| `zune-image` | Hot-path static decode (jpeg/png/webp/bmp/psd) |
| `image` | Fallback decode, ico/tiff, resize fallback, icon decoding |
| `imagesize` | Header-only dimension probing |
| `fast_image_resize` | Main CPU resampling path |
| `memmap2` | Memory-mapped media reads |
| `gif`, `gif-dispose` | GIF frame decode and disposal |
| `webp-animation` | Animated WebP frame decode |

### 15.3 Image codec add-ons

| Crate | Role |
| --- | --- |
| `libwebp-sys2` | FFI to the C `libwebp` decoder, so a static WebP can be scaled during decode |
| `kamadak-exif` | Reads IFD1 thumbnails for the small-preview fast path |
| `turbojpeg` | `libjpeg-turbo` decoder with IDCT scaling (default feature; `--no-default-features` omits it) |

### 15.4 Video

| Crate | Role |
| --- | --- |
| `gstreamer` | Pipeline, URI, state changes, bus |
| `gstreamer-video` | Caps, colorimetry, frame metadata |
| `gstreamer-app` | `appsink` frame extraction |
| `bytes` | Shared frame pixel ownership |
| `image-simd` (alias of `wide`) | SIMD limited-range expansion |

There is no `gstreamer-audio` dependency: audio is wired through `playbin`'s own audio bin
(`autoaudiosink` plus a `volume` element), not the crate.

### 15.5 Concurrency, data structures, caching

| Crate | Role |
| --- | --- |
| `rayon` | Parallel decode-adjacent work; the manga decode pool is a dedicated `ThreadPool` |
| `crossbeam-channel`, `crossbeam-queue` | Bounded queues between UI and workers |
| `parking_lot` | Low-overhead `Mutex`/`RwLock` |
| `lru` | Directory lists, unpinned texture eviction, GPU bind-group cache |
| `hashbrown` | Hot-path maps |
| `hdrhistogram` | Percentile metric windows |
| `jwalk` | Fast directory walking |
| `smallvec` | Stack-backed vectors in geometry code |
| `redb` | On-disk metadata and folder-travel caches |
| `moka` | Weighted solo decoded-image cache |
| `rstar` | R-tree viewport virtualization |

### 15.6 Windows integration and build tooling

| Crate | Role |
| --- | --- |
| `interprocess` | Single-instance IPC |
| `winapi` | Window state, environment, mutex, subclassing |
| `windows` | Shell/COM interop (shortcut resolution, reveal in Explorer), `GlobalMemoryStatusEx` for the decode RAM guard, `WinHttp` for the release check and installer download |
| `clipboard-win` | Cut/copy/paste file lists |
| `raw-window-handle` | Same version as eframe/winit, for `HasWindowHandle` |
| `winres` (build-dep) | Icon embedding, build-commit stamping, and the `riv_legacy_build` cfg for the legacy installer variant |

`fs_extra` and `directories` are no longer build dependencies: `build.rs` no longer copies
`assets/config.ini` beside the exe or syncs AppData config at build time. Stopping a running
copy so the link can replace its exe also no longer lives in `build.rs`: a build script cannot
tell `cargo test --release` from a final binary build (both arrive as `PROFILE=release`), so
killing there murdered a running app during tests. `Stop-RunningApp` now lives in the
final-build scripts (`scripts/build-release.ps1`, `build-installers.ps1`) only.

---

## 16. Reading order

1. `src/main.rs` → `src/app/mod.rs` (what exists) and `src/app/app_loop.rs` (what happens).
2. `src/app/media/load.rs` → `src/app/ui/texture.rs` → `src/app/ui/draw_image.rs` (one image).
3. `src/media_index.rs` → `src/app/navigation.rs` (neighbours).
4. `src/manga_loader/mod.rs` → `demand.rs` → `coordinator.rs` → `take.rs` (many images).
5. `src/app/manga/draw_item.rs` + `src/app/manga/demand.rs` (what the UI asks for).
6. `src/video_player/mod.rs` → `player_init.rs` → `player_frames.rs` (video), then
   `src/wgpu_shaders/mod.rs` → `scaling.rs` / `d3d_video.rs` (how a frame reaches the screen).
7. `src/config/mod.rs` → `src/settings_registry/mod.rs` (settings).
8. `src/updater.rs` → `src/app/update.rs` (auto-update) and `src/diag.rs` (when something freezes).

### 16.1 Splitting history

`src/app/` was carved out of a 34k-line `src/main.rs`; `manga_loader/`, `settings_registry/`,
`video_player/`, `image_loader/`, `config/` and `metadata_cache/` were each one file before that.
The mechanical rules that keep the result compiling, which a new module must follow:

- `app/`: the `ImageViewer` struct and everything that must see its private fields stay in
  `app/mod.rs`; a child declares methods as `impl ImageViewer` blocks and imports
  `crate::app::*`. Fields referenced across files are `pub(crate)`.
- Split modules: each file starts with `#![allow(unused_imports)]`, `use super::*;` (so `mod.rs`
  re-exports feed it) and the original crate-root `use` list; `mod.rs` only wires children and
  re-exports them with `#[allow(unused_imports)] pub(crate) use child::*;`.
- `include_bytes!` / `include_image!` / `include_str!` paths are relative to the *invoking file*;
  a moved item must repoint them (`../../assets/...`).
