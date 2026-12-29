# Architecture (compact)

> Compact engineering map for AI agents, documented against `v0.5.9` (`HEAD 27c36b3`; `Cargo.toml` says 0.5.9, `CHANGELOG.md` has `## [0.5.9]` unreleased, no `v0.5.9` tag exists — latest tag is `v0.5.8`). `path::Symbol` in the code is ground truth — read the code before changing behaviour; prose says what things are *for*, the ordering invariants, and why, and the symbol lists are the grep map. `GLOSSARY.md` is the handoff vocabulary, `README.md` and `docs/` are the user's side, `AGENTS.md` is the short rule sheet.

**The whole thing in one paragraph.** `rust-image-viewer` is a single-window Windows 10/11 image and video viewer built as one synchronous `egui` UI thread that owns all state and draws every frame, plus bounded background pipelines that probe, decode, play and cache. A launch sizes the window to the file before the window exists: `startup_prewarm` probes and decodes the first image while eframe/wgpu boot, the window starts DWM-cloaked at the target rectangle and is revealed only after a final frame at the right size has swapped. A single item (Floating Solo / Solo Fullscreen) travels dimension memo → LOD texture side → `decoded_image_cache` → solo texture LRU → `texture_upload::upload` → the `wgpu_shaders/scaling` pipeline; next/previous keeps the old frame as a placeholder, probes neighbours through a latest-only coordinator and swaps. Multi-item fullscreen (`Mode::Strip`: Long Strip, Masonry, Gallery) runs `MangaLoader` on dimension-first layout, a re-keyable screen-priority `WorkQueue`, bounded decode workers, a pinned-visible `MangaTextureCache` with a byte budget, and budgeted UI-side uploads; visibility comes from a linear scan or an R-tree. Video is a GStreamer `playbin3` pipeline with ranked hardware decoders, zero-copy D3D12/D3D11 shared surfaces or an NV12 WGSL shader, accurate decode-through seeks, one focused strip tile at a time, and exact ASS subtitles on a separate `assrender` micro-pipeline; thumbnails come from a probe-gated first-frame extractor with alpha support. Persistence is `presets/<name>.ini` + `state.ini`, a `redb` metadata cache (`metadata_cache.redb`, no thumbnails), `folder_travel_cache.redb`, `stash.tsv` and generated attribution. Everything below is detail on those steps: know geometry before pixels, decode off the UI thread, bound every queue and byte budget, give every cache key something that can prove validity, and never let one bad file or a lost GPU device take the window down.

**Where to start reading.** [Startup to first paint](#3-startup-to-first-paint-srcappbootstraprs-srcappstartup_prewarmrs-srcappwindowstartuprs) for the process shape and reveal, [Solo media pipeline](#5-solo-media-pipeline-srcappmedia-srcappsolo-srcimage_loader) for one file's request lifetime, [Multi-item fullscreen: Long Strip and Masonry](#6-multi-item-fullscreen-long-strip-and-masonry-srcmanga_loader-srcappmanga-srcappmasonry) for the dense-layout pipeline, [Image and animation architecture](#9-image-and-animation-architecture-srcimage_loader-srcimage_metadata) and [Video architecture](#10-video-architecture-srcvideo_player-srcvideo_thumbnailrs-srcappvideo) for decoders, and [Rendering and GPU shaders](#11-rendering-and-gpu-shaders-srcwgpu_shaders-srctexture_uploadrs) for what reaches the screen. Read [Frame loop](#4-frame-loop-srcappapp_looprs) before touching anything per-frame and [Cache hierarchy](#8-cache-hierarchy-srcmetadata_cache-srcfolder_travel_cachers-srcappcache_staters) before touching a cache.

**Jump to the section that answers your question — this file is a reference, not a read-through.**

- **1. Design goals and non-goals** -- what the app optimises for, and what it refuses to be.
- **2. Codebase map** -- where every file lives (all 360 `src/` files), module ownership, the `app/` sub-module table, hot entry points.
- **3. Startup to first paint** -- process entry order, pre-window sizing and `startup_prewarm`, `NativeOptions`, `init_viewer`, the cloaked reveal.
- **4. Frame loop** -- what `impl eframe::App` does each frame in what order, repaint scheduling, folder-browsing chrome.
- **5. Solo media pipeline** -- how one image or video is loaded, placed, cached and replaced; directory index, placeholders, neighbour probing.
- **6. Multi-item fullscreen: Long Strip and Masonry** -- `MangaLoader`, unified `Demand`, worker topology, dimension-first layout, priority, LOD, tiling, probe gate, strip cache across a solo round-trip.
- **7. Visible-item queries** -- linear vs R-tree visibility, the 15 LOD buckets, serve order.
- **8. Cache hierarchy** -- every cache tier with key and bound, the redb metadata cache, cache-key identity.
- **9. Image and animation architecture** -- static decode paths and budgets, GIF/APNG/WebP streaming, shared animation interface, image metadata pipeline.
- **10. Video architecture** -- GStreamer pipeline and ranks, alpha, first-frame extraction, frame queue, seek/buffering, focus policy, GPU bounds, probes, subtitles and ASS.
- **11. Rendering and GPU shaders** -- the five `.wgsl` modules and five pipelines, scaling tiers and warm-up, video surfaces.
- **12. UI, modes and settings** -- mode machine, texture uploads, settings/presets, windowing and transitions, input, overlays, stash, file mutations, floating zoom, auto-update.
- **13. Observability** -- metrics overlay, `RIV_DIAG` forensics and trace switches, probes, logs, regression checks.
- **14. Performance catalogue** -- techniques, evidence and reverted dead ends.
- **15. Third-party crate map** -- every dependency in `Cargo.toml` and what it is for.
- **16. Reading order** -- how to read the tree, test layout and isolation, hooks, generated files, CI release guards, splitting rules.

---

## 1. Design goals and non-goals

> What the app optimises for: next visible frame now, not feature breadth. Any change that adds work to the UI thread's frame path (§4) is suspect.

- **Core goals:** very fast single-file open; very fast previous/next navigation in the same folder; smooth fullscreen Long Strip, Masonry and Gallery browsing; low idle CPU with bounded RAM and VRAM growth; one shared resize/downscale boundary for static images, animated frames, manga pages and video thumbnails; native-feeling Windows maximize, restore, fullscreen and single-instance behaviour.
- **Non-goals:** digital asset management; library indexing across many folders; editing workflows; deep metadata authoring; multiple simultaneous live video tiles playing at once.

---

## 2. Codebase map

> Where code lives and which file owns what. `src/` has 360 files = **355 `.rs` + 5 `.wgsl`** across 26 directories; every one is listed in §2.2. New behaviour goes into the innermost module whose name already covers it; only a genuinely new subsystem earns a new top-level file, declared in `src/main.rs` and re-exported from `src/prelude.rs` if more than one file reads it.

### 2.1 Top-level shape

`Cargo.toml`: package `rust-image-viewer` 0.5.9, edition 2021, `rust-version = "1.99"`, `build = "build.rs"`, single bin `rust-image-viewer` at `src/main.rs`, no `[workspace]` and no `[lib]`, `[features]` `default = []` plus optional `mimalloc-allocator` and `turbojpeg`. `src/main.rs` is **77 lines**: `mod` declarations, the crate-root re-exports, and `#[cfg(all(target_os = "windows", feature = "mimalloc-allocator"))] static GLOBAL_ALLOCATOR`; `main()` itself lives in `src/app/bootstrap.rs`.

| Path | Responsibility (`file::Symbol` ground truth) |
| --- | --- |
| `src/main.rs` | Module list, `GLOBAL_ALLOCATOR` (optional `mimalloc`), crate wiring only. |
| `src/prelude.rs` | Every crate-root `use`, re-exported `pub(crate)`; each module does `use crate::prelude::*;` instead of repeating the list. |
| `src/app_dirs.rs` | `%APPDATA%` / `%LOCALAPPDATA%` app dirs via `directories::BaseDirs` (`APP_DIR_NAME = "rust-image-viewer"`); a test build resolves to a per-process temp sandbox instead, so `cargo test` never rewrites the live profile (§16). |
| `src/async_runtime.rs` | Shared Tokio runtime (`rt-multi-thread`, `sync`, `time` — no `net`), `spawn_blocking_or_thread` with OS-thread fallback; never blocks the UI thread. |
| `src/cache_key.rs` | Path → cache-key identity, `KeyScope::{Bare, TextureSide(u32), TravelLayout(&'static str)}`; `key()` and `file_identity()` (size + mtime). §8.2. |
| `src/diag.rs` | Opt-in `env.local` forensics: stage timings, counters, hang watchdog, panic hook, 32 MiB log (last 3 kept). Disabled costs a cached `bool` load. §13.2. |
| `src/first_frame.rs` | `FirstFrame { pixels, width, height, original_width, original_height, color_image }` — first-frame RGBA payload shared by video thumbnails and cached image frames (NOT timeout code; timeouts live in `src/app/video/first_frame.rs` and `src/video_thumbnail.rs`). |
| `src/folder_travel_cache.rs` | redb `folder_travel_cache.redb`, table `folder_travel_positions`, `FolderTravelLayoutMode::{LongStrip, Masonry}`, key `cache_key::key(dir, TravelLayout)`; 64 MiB file default, write queue 256, RAM mirror 256, schema v1 — returning to a folder restores its scroll offset. |
| `src/image_resize.rs` | `resize_rgba` / `downscale_rgba_if_needed` over `fast_image_resize` with `image` fallback — the one CPU resampling boundary before texture upload. |
| `src/manga_spatial.rs` | `rstar::RTree` wrapper (`SpatialRect { index, min, max }`, `query_indices`, `query_vertical_band`) — keeps visibility queries sublinear in huge folders. §7. |
| `src/media_index.rs` | `MediaDirectoryIndex`: `lru::LruCache` of scanned directories (64 default); known mtime revalidates after 250 ms, unknown after 2 s; a miss spawns a background `jwalk` scan; scans anchored to the cached directory key. §5.2. |
| `src/perf_metrics.rs` | `Metric`, `PerfMetrics`: `hdrhistogram` windows for p95 plus counters; feeds the metrics overlay. §13.1. |
| `src/probe_gpu.rs` | `--probe-gpu` / `--probe-gpu-play` headless DX12 probes. §10.9. |
| `src/probe_video.rs` | `--probe-video` headless decode probe printing ranks, autoplugged path and recorded reasons. §10.3. |
| `src/single_instance.rs` | Named mutex + namespaced socket handoff (Windows): a second launch reuses the open window. `FileReceiver`, `Primary` / `Secondary` / `Disabled`. |
| `src/texture_upload.rs` | `UploadKind`, `UploadPolicy`, `upload`, mipmap gate, `MAX_UPLOAD_RGBA_BYTES = 256 MiB`; RGBA → `egui::ColorImage` workers call (`rgba_slice_to_color_image`, `rgba_vec_to_color_image`). §12.2. |
| `src/updater.rs` | Release check (`releases/latest/download/version.txt`), `parse_version`, variant-aware installer download/launch, `time_until_check(&Config)` / `note_check`, `MIN_INSTALLER_BYTES = 256 KiB`. §12.10. |
| `src/video_thumbnail.rs` | Video dimension probe without a live player: GStreamer preroll deadline 1500 ms (8 s `set_state(Paused)` timeout), or Windows shell metadata without GStreamer. §10.4. |
| `src/viewer_mode.rs` | `Mode`, `ModeState`, `ModeEvent`, `MangaLayoutMode`, `TitlebarToggleReturnMode`, `StripReturn`, titlebar latches — decisions only, effects stay in `app/`. §12.1. |
| `src/window_geometry.rs` | Physical-pixel display/work-area geometry, clamping, DPI transitions; windows never become unreachable (including fully off the left/top edge). §3.5. |
| `src/windows_env.rs` | Win32 glue: registry PATH refresh, covered transitions (opaque ghost, DWM cloak, reveal tracker), native maximize/restore and move loop, final-rect DPI placement, Win+arrow chord redirection + settled rectangles, scale-change subclass, icon install, taskbar identity, native frame theme (`set_window_dark_titlebar`), `main_hwnd` primary-mouse capture, synchronous cursor resync, `WH_KEYBOARD_LL` arrow-swallow hook. §12.4–§12.5. |
| `src/windows_zoom_stage.rs` | `ZoomStageWindow`: reusable `WS_EX_LAYERED` window + capacity-bucketed premultiplied-BGRA DIB, `UpdateLayeredWindow` commits, wheel/interrupt/mouse queues, `dwm_flush` + composition-refresh pacing; 2 tests. §12.9. |
| `src/work_queue.rs` | `WorkQueue`: shared, re-keyable, droppable priority queue — `(priority, seq)` order, coalesced wakes, `QueueStats`; lets the UI re-prioritise background work up to the instant a worker pops it. §6.6. |

Non-`src/` surfaces: `build.rs` (build-commit / legacy-CPU `riv_legacy_build` stamping, icon embedding, delay-loaded GStreamer DLLs), `build-installers.ps1` (AVX2 + `-legacy` x86-64-v2 installers), `packaging/nsis/installer.nsi` (NSIS template, WiX/MSI migration), `.github/workflows/*.yml` (tag-gated release + a test copy of the deploy guards), `assets/presets/default.ini` (built-in preset, byte-identity invariant in §16), `assets/config.ini` (legacy `config.ini` reference + migration template, read through `INI_ALIASES`), `LICENSES/` (generated `THIRD-PARTY.md` + SPDX texts beside it).

### 2.2 Complete `src/` inventory (355 `.rs` + 5 `.wgsl` = 360 files, 26 directories)

> Every file under `src/` at `HEAD 27c36b3`, by directory, with the directory's ownership in one line. Grep here first, then open the file's `//!` header (each is a one-line ownership statement; the `manga_loader/`, `settings_registry/`, `video_player/`, `image_loader/`, `config/` and `metadata_cache/` `mod.rs` files open with a concern → child table). Added after the previous architecture revision (0.5.7–0.5.9): `src/app/folder/loading.rs`, `src/app/input/numpad.rs`, `src/app/startup_prewarm.rs`, `src/wgpu_shaders/scaling_fast.wgsl`, `src/wgpu_shaders/scaling_lanczos2.wgsl`, and the old single scaling shader renamed (R055) to `src/wgpu_shaders/scaling_lanczos3.wgsl`.

- **`src/` (23)** — crate root single-file subsystems — every row of §2.1.
  `src/app_dirs.rs` `src/async_runtime.rs` `src/cache_key.rs` `src/diag.rs` `src/first_frame.rs` `src/folder_travel_cache.rs` `src/image_resize.rs` `src/main.rs` `src/manga_spatial.rs` `src/media_index.rs` `src/perf_metrics.rs` `src/prelude.rs` `src/probe_gpu.rs` `src/probe_video.rs` `src/single_instance.rs` `src/texture_upload.rs` `src/updater.rs` `src/video_thumbnail.rs` `src/viewer_mode.rs` `src/window_geometry.rs` `src/windows_env.rs` `src/windows_zoom_stage.rs` `src/work_queue.rs`
- **`src/app/` (21)** — the application module — §2.3.
  `src/app/app_loop.rs` `src/app/bootstrap.rs` `src/app/cache_state.rs` `src/app/core_state.rs` `src/app/decode.rs` `src/app/device_loss.rs` `src/app/exit.rs` `src/app/floating_zoom.rs` `src/app/history.rs` `src/app/metadata.rs` `src/app/mod.rs` `src/app/navigation.rs` `src/app/paths.rs` `src/app/platform.rs` `src/app/runtime_diag.rs` `src/app/startup_prewarm.rs` `src/app/state.rs` `src/app/tests.rs` `src/app/theme.rs` `src/app/update.rs` `src/app/workers.rs`
- **`src/app/diagnostics/` (3)** — FPS sampling, per-frame diag stats (overlay itself in `ui/`).
  `src/app/diagnostics/fps.rs` `src/app/diagnostics/frame_stats.rs` `src/app/diagnostics/mod.rs`
- **`src/app/dialogs/` (8)** — delete/rename/exit modals, undo/redo confirmation, modal thumbnails/preview, View Metadata window, dialog shell.
  `src/app/dialogs/confirm.rs` `src/app/dialogs/exit.rs` `src/app/dialogs/history.rs` `src/app/dialogs/metadata.rs` `src/app/dialogs/mod.rs` `src/app/dialogs/preview.rs` `src/app/dialogs/thumbnails.rs` `src/app/dialogs/window.rs`
- **`src/app/files/` (9)** — mark selection, file action menu, rename, clipboard, context menu, file-size probes, global file shortcuts, reveal/open-with.
  `src/app/files/clipboard.rs` `src/app/files/location.rs` `src/app/files/mark_selection.rs` `src/app/files/marks.rs` `src/app/files/menu.rs` `src/app/files/mod.rs` `src/app/files/rename.rs` `src/app/files/shortcuts.rs` `src/app/files/size.rs`
- **`src/app/folder/` (7)** — media list mutation, folder placeholders/browse cards, breadcrumbs, back/forward history, scan polling, async folder-jump loading card.
  `src/app/folder/breadcrumbs.rs` `src/app/folder/browse.rs` `src/app/folder/history.rs` `src/app/folder/list.rs` `src/app/folder/loading.rs` `src/app/folder/mod.rs` `src/app/folder/scan.rs`
- **`src/app/fullscreen/` (4)** — per-image view memory, rotation/flip state, Long Strip reset/orientation.
  `src/app/fullscreen/long_strip.rs` `src/app/fullscreen/mod.rs` `src/app/fullscreen/orientation.rs` `src/app/fullscreen/view_state.rs`
- **`src/app/help/` (3)** — shortcut help labels and the Help tab.
  `src/app/help/labels.rs` `src/app/help/mod.rs` `src/app/help/tab.rs`
- **`src/app/input/` (6)** — `draw_controls` + `handle_input`, action dispatch, binding evaluation, priority shortcuts, physical numpad state.
  `src/app/input/actions.rs` `src/app/input/bindings.rs` `src/app/input/input.rs` `src/app/input/mod.rs` `src/app/input/numpad.rs` `src/app/input/shortcuts.rs`
- **`src/app/manga/` (41)** — Long Strip / Masonry / Gallery UI side: layouts, uploads, demand accounting, preload, drawing, video tiles, scroll physics, playback safety gate, strip entry/return.
  `src/app/manga/anim.rs` `src/app/manga/autoscroll.rs` `src/app/manga/cache.rs` `src/app/manga/chrome.rs` `src/app/manga/demand.rs` `src/app/manga/draw.rs` `src/app/manga/draw_item.rs` `src/app/manga/enter.rs` `src/app/manga/focus.rs` `src/app/manga/hit_test.rs` `src/app/manga/layout_cache.rs` `src/app/manga/layout_height.rs` `src/app/manga/lod.rs` `src/app/manga/lod_preload.rs` `src/app/manga/mailbox.rs` `src/app/manga/masonry_layout.rs` `src/app/manga/masonry_lod.rs` `src/app/manga/media_type.rs` `src/app/manga/mod.rs` `src/app/manga/mode_state.rs` `src/app/manga/mode_toggle.rs` `src/app/manga/page_nav.rs` `src/app/manga/preload_meta.rs` `src/app/manga/preload_queue.rs` `src/app/manga/process_loads.rs` `src/app/manga/retry.rs` `src/app/manga/runtime.rs` `src/app/manga/scroll.rs` `src/app/manga/scroll_input.rs` `src/app/manga/spatial.rs` `src/app/manga/strip_return.rs` `src/app/manga/suspend.rs` `src/app/manga/toggle.rs` `src/app/manga/upload.rs` `src/app/manga/video_controls.rs` `src/app/manga/video_focus.rs` `src/app/manga/video_load.rs` `src/app/manga/video_safety.rs` `src/app/manga/video_textures.rs` `src/app/manga/video_visibility.rs` `src/app/manga/visible_index.rs`
- **`src/app/masonry/` (2)** — authoritative dimension bookkeeping + folder metadata snapshots.
  `src/app/masonry/dim_cache.rs` `src/app/masonry/mod.rs`
- **`src/app/media/` (8)** — `load_media_internal`, async solo image/video loads, media swap placeholders, displayed-size maths, animated controls, GIF seekbar, WebP fps.
  `src/app/media/animated.rs` `src/app/media/dims.rs` `src/app/media/gif_seekbar.rs` `src/app/media/load.rs` `src/app/media/mod.rs` `src/app/media/solo_load.rs` `src/app/media/swap.rs` `src/app/media/webp_fps.rs`
- **`src/app/settings/` (9)** — settings window values/actions/widgets/rows/presets/tabs/modal/row capture menu.
  `src/app/settings/actions.rs` `src/app/settings/mod.rs` `src/app/settings/modal.rs` `src/app/settings/presets.rs` `src/app/settings/row_menu.rs` `src/app/settings/rows.rs` `src/app/settings/tabs.rs` `src/app/settings/values.rs` `src/app/settings/widgets.rs`
- **`src/app/solo/` (4)** — solo texture cache, LOD target sides, neighbour probing/preloading.
  `src/app/solo/lod.rs` `src/app/solo/mod.rs` `src/app/solo/probe.rs` `src/app/solo/textures.rs`
- **`src/app/stash/` (10)** — Stash window: gallery, selection/rubber band, chips + context menu, keyboard navigation, hover video preview, details column, `stash.tsv` store.
  `src/app/stash/details.rs` `src/app/stash/draw.rs` `src/app/stash/geometry.rs` `src/app/stash/menu.rs` `src/app/stash/mod.rs` `src/app/stash/nav.rs` `src/app/stash/open.rs` `src/app/stash/preview.rs` `src/app/stash/selection.rs` `src/app/stash/store.rs`
- **`src/app/ui/` (19)** — palette widgets, overlays, icons, app icon, title bar, pointer/autohide, solo draw, zoom math, floating resize, chrome text selection + Copy menus.
  `src/app/ui/animation.rs` `src/app/ui/app_icon.rs` `src/app/ui/chrome_text.rs` `src/app/ui/controls.rs` `src/app/ui/draw_image.rs` `src/app/ui/fab.rs` `src/app/ui/floating_resize.rs` `src/app/ui/icons.rs` `src/app/ui/mark_chip.rs` `src/app/ui/menu.rs` `src/app/ui/mod.rs` `src/app/ui/overlays.rs` `src/app/ui/pointer.rs` `src/app/ui/texture.rs` `src/app/ui/titlebar.rs` `src/app/ui/titlebar_layout.rs` `src/app/ui/zoom.rs` `src/app/ui/zoom_at.rs` `src/app/ui/zoom_steps.rs`
- **`src/app/video/` (11)** — playback availability state, track popups, video navigation, icons, resume positions, seek gesture, seekbar, first-frame extraction, subtitle overlay.
  `src/app/video/controls.rs` `src/app/video/first_frame.rs` `src/app/video/icons.rs` `src/app/video/mod.rs` `src/app/video/nav.rs` `src/app/video/resume.rs` `src/app/video/seek_mode.rs` `src/app/video/seekbar.rs` `src/app/video/state.rs` `src/app/video/subtitle_overlay.rs` `src/app/video/tracks.rs`
- **`src/app/window/` (12)** — layout application, display lookup, window rects, fullscreen transitions, dragging, autosize, title text, startup visibility, monitor queries, floating zoom stage driver.
  `src/app/window/autosize.rs` `src/app/window/display.rs` `src/app/window/drag.rs` `src/app/window/floating_zoom_driver.rs` `src/app/window/fullscreen.rs` `src/app/window/layout.rs` `src/app/window/layout_apply.rs` `src/app/window/mod.rs` `src/app/window/monitor.rs` `src/app/window/rects.rs` `src/app/window/startup.rs` `src/app/window/title.rs`
- **`src/config/` (16)** — INI alias table, `Config` struct, defaults, presets parsing/rendering, `state.ini`, actions/keys/bindings/types.
  `src/config/actions.rs` `src/config/binding_text.rs` `src/config/bindings.rs` `src/config/config_struct.rs` `src/config/defaults.rs` `src/config/ini_aliases.rs` `src/config/ini_sections.rs` `src/config/ini_text.rs` `src/config/io.rs` `src/config/keys.rs` `src/config/mod.rs` `src/config/parse_ini.rs` `src/config/paths.rs` `src/config/state_file.rs` `src/config/tests.rs` `src/config/types.rs`
- **`src/image_loader/` (36)** — static image + GIF + animated WebP + APNG decode, directory enumeration, RAW, budgets, metadata tests.
  `src/image_loader/anim_stream.rs` `src/image_loader/animation.rs` `src/image_loader/apng.rs` `src/image_loader/budget.rs` `src/image_loader/constants.rs` `src/image_loader/constructors.rs` `src/image_loader/decode_static.rs` `src/image_loader/directory.rs` `src/image_loader/display.rs` `src/image_loader/exif.rs` `src/image_loader/extensions.rs` `src/image_loader/gif_decode.rs` `src/image_loader/image_decode.rs` `src/image_loader/large_decode.rs` `src/image_loader/load.rs` `src/image_loader/loaded.rs` `src/image_loader/memory_budget.rs` `src/image_loader/metadata_tests.rs` `src/image_loader/mod.rs` `src/image_loader/multi_metadata_tests.rs` `src/image_loader/probe.rs` `src/image_loader/raw_preview.rs` `src/image_loader/reader.rs` `src/image_loader/rotate.rs` `src/image_loader/rotation.rs` `src/image_loader/screen_frame.rs` `src/image_loader/shortcuts.rs` `src/image_loader/sorting.rs` `src/image_loader/tests.rs` `src/image_loader/turbojpeg_decode.rs` `src/image_loader/types.rs` `src/image_loader/webp_frames.rs` `src/image_loader/webp_native.rs` `src/image_loader/webp_stream.rs` `src/image_loader/wic_raw.rs` `src/image_loader/zune.rs`
- **`src/image_metadata/` (13)** — gated metadata pipeline: chunk extraction, per-standard parsers, ICC/orientation application, summary cache.
  `src/image_metadata/apply.rs` `src/image_metadata/c2pa.rs` `src/image_metadata/cache.rs` `src/image_metadata/exif_parse.rs` `src/image_metadata/extract.rs` `src/image_metadata/icc.rs` `src/image_metadata/iptc.rs` `src/image_metadata/makernotes.rs` `src/image_metadata/mod.rs` `src/image_metadata/multi_tests.rs` `src/image_metadata/tests.rs` `src/image_metadata/types.rs` `src/image_metadata/xmp.rs`
- **`src/manga_loader/` (27)** — Long Strip / Masonry / Gallery background pipeline: loader, coordinator, decode, prefetch, demand, probe gate, tiling, texture cache, revive.
  `src/manga_loader/backoff.rs` `src/manga_loader/budget.rs` `src/manga_loader/cache_control.rs` `src/manga_loader/constants.rs` `src/manga_loader/coordinator.rs` `src/manga_loader/ctor.rs` `src/manga_loader/decode.rs` `src/manga_loader/demand.rs` `src/manga_loader/demand_types.rs` `src/manga_loader/dim_base.rs` `src/manga_loader/limits.rs` `src/manga_loader/loader.rs` `src/manga_loader/mod.rs` `src/manga_loader/prefetch.rs` `src/manga_loader/probe_dims.rs` `src/manga_loader/probe_gate.rs` `src/manga_loader/queries.rs` `src/manga_loader/retry.rs` `src/manga_loader/retry_visible.rs` `src/manga_loader/revive.rs` `src/manga_loader/states.rs` `src/manga_loader/take.rs` `src/manga_loader/tests.rs` `src/manga_loader/texture_cache.rs` `src/manga_loader/tiling.rs` `src/manga_loader/trace.rs` `src/manga_loader/types.rs`
- **`src/metadata_cache/` (19)** — persistent redb dimension cache + RAM mirror + writer thread.
  `src/metadata_cache/api.rs` `src/metadata_cache/backend.rs` `src/metadata_cache/cache.rs` `src/metadata_cache/constants.rs` `src/metadata_cache/detect.rs` `src/metadata_cache/encode.rs` `src/metadata_cache/file_type.rs` `src/metadata_cache/flags.rs` `src/metadata_cache/global.rs` `src/metadata_cache/mod.rs` `src/metadata_cache/open.rs` `src/metadata_cache/records.rs` `src/metadata_cache/shutdown.rs` `src/metadata_cache/stats.rs` `src/metadata_cache/test_hooks.rs` `src/metadata_cache/tests.rs` `src/metadata_cache/time.rs` `src/metadata_cache/types.rs` `src/metadata_cache/writer.rs`
- **`src/settings_registry/` (9)** — declarative setting table (`SETTINGS`), generic get/set/accessors, presets render/parse, guards, text.
  `src/settings_registry/accessors.rs` `src/settings_registry/api.rs` `src/settings_registry/guards.rs` `src/settings_registry/mod.rs` `src/settings_registry/presets.rs` `src/settings_registry/table.rs` `src/settings_registry/tests.rs` `src/settings_registry/text.rs` `src/settings_registry/types.rs`
- **`src/video_player/` (31)** — GStreamer pipeline, decoder ranks, alpha, zero-copy frames, seek, subtitles, ASS renderer.
  `src/video_player/alpha.rs` `src/video_player/ass_renderer.rs` `src/video_player/bus_errors.rs` `src/video_player/candidates.rs` `src/video_player/caps.rs` `src/video_player/container_guard.rs` `src/video_player/container_subtitles.rs` `src/video_player/control.rs` `src/video_player/create.rs` `src/video_player/d3d11.rs` `src/video_player/d3d12.rs` `src/video_player/decoders.rs` `src/video_player/demotions.rs` `src/video_player/env.rs` `src/video_player/format.rs` `src/video_player/gst_threads.rs` `src/video_player/labels.rs` `src/video_player/limited_range.rs` `src/video_player/mod.rs` `src/video_player/player.rs` `src/video_player/player_frames.rs` `src/video_player/player_init.rs` `src/video_player/player_seek.rs` `src/video_player/player_tracks.rs` `src/video_player/player_transport.rs` `src/video_player/player_volume.rs` `src/video_player/properties.rs` `src/video_player/state.rs` `src/video_player/subtitles.rs` `src/video_player/tests.rs` `src/video_player/types.rs`
- **`src/wgpu_shaders/` (9)** — WGSL GPU scaling (3 modules + `scaling.rs`), NV12 YUV→RGB shader, D3D12/D3D11 zero-copy renderer.
  `src/wgpu_shaders/d3d_video.rs` `src/wgpu_shaders/d3d_video.wgsl` `src/wgpu_shaders/mod.rs` `src/wgpu_shaders/nv12_video.rs` `src/wgpu_shaders/nv12_video.wgsl` `src/wgpu_shaders/scaling.rs` `src/wgpu_shaders/scaling_fast.wgsl` `src/wgpu_shaders/scaling_lanczos2.wgsl` `src/wgpu_shaders/scaling_lanczos3.wgsl`

### 2.3 `src/app/` — the application module

`src/app/mod.rs` holds `pub(crate) struct ImageViewer` with **443 named fields** (434 unconditional + 9 `#[cfg(target_os = "windows")]`: `pending_viewer_rect`, `pending_transition_screenshot`, `transition_cover_generation`, `transition_cover_request`, `zoom_stage_window`, `floating_zoom_session`, `floating_zoom_source_proxy`, `floating_zoom_last_pan_key`, `file_receiver`), **91 associated constants** (second `impl ImageViewer` block at `src/app/mod.rs:1908`), and `Default`/`Drop`. Three free consts sit beside it: `FLOATING_LAYOUT_SIZE_TOLERANCE_PT = 2.0`, `PENDING_FLOATING_LAYOUT_TIMEOUT = 120 ms`, `PENDING_FULLSCREEN_LAYOUT_TIMEOUT = 120 ms`. Every method of `ImageViewer` lives in a child module as its own `impl ImageViewer` block; `app/mod.rs` re-exports each child, so a method is callable anywhere in `app/` regardless of which file defines it. The struct stays in `mod.rs` because its fields are `pub(crate)` but the *type* must stay private to `app` — no module outside `app/` can construct or inspect a viewer. Children reach fields through `use crate::app::*;`.

Direct `src/app/` files (21):

| File | Owns |
| --- | --- |
| `mod.rs` | `ImageViewer` struct + 91 consts + `Default`/`Drop` + child wiring |
| `bootstrap.rs` | `main()`: diagnostics, single instance, pre-window sizing, `run_native` |
| `app_loop.rs` | `impl eframe::App`: `logic()`, `ui()`, `clear_color()` (§4) |
| `state.rs` | owned state types (menus, modals, layouts, snapshots, coordinators, `StashState`, `SoloVideoUpgradeSync`) |
| `cache_state.rs` | decoded-image / texture cache entries + byte limits |
| `core_state.rs` | small cross-cutting queries (list signature, exit locks, `masonry_metadata_ram_cache_limit_bytes`) |
| `decode.rs` | decoder preferences, upload policy inputs, `init_viewer`, scaling warm-up calls |
| `exit.rs` | fast-exit path, parked-viewer restore/reveal |
| `floating_zoom.rs` | floating scroll-zoom maths, drag/click handoff types, 32.32 bilinear resampler |
| `history.rs` | undo/redo of file mutations (Recycle Bin, rename, stash) |
| `metadata.rs` | metadata settings toggles → cache invalidation + reload (§9.5) |
| `navigation.rs` | solo next/prev/first/last |
| `paths.rs` | file stamps and the Windows Ctrl+V probe |
| `platform.rs` | Windows-only: CJK fonts, reveal-in-explorer, default app, shell "Open with", file-association groups |
| `runtime_diag.rs` | tracing subscriber init (`RIV_LOG`/`RUST_LOG`, `RIV_PUFFIN`) + panic report hook |
| `startup_prewarm.rs` | detached `"startup-image-prewarm"` thread: probe + first-image decode before the window; adopt/discard (§3.2) |
| `tests.rs` | 276 unit tests of the state machines (1 `#[ignore]`) |
| `theme.rs` | light/dark palettes + widget painters (`install_viewer_visuals`, toggle tracks) |
| `update.rs` | update chip, periodic check, download/install dialog (`UPDATE_CHIP_PAD = 11`) |
| `device_loss.rs` | wgpu device-lost/OOM hook, DXGI removal reason, `device-loss.log` (§10.8, §13.2) |
| `workers.rs` | background coordinators (media load, solo probe, folder thumbnails) + wake |

| Sub-module | Files | Owns |
| --- | --- | --- |
| `ui/` | 19 | palette-driven widgets, overlays, icons, `app_icon`, title bar, pointer/autohide, the solo draw, zoom math, floating resize, chrome text selection + Copy menus |
| `input/` | 6 | `draw_controls` (the whole top/bottom chrome), `handle_input`, action dispatch, binding evaluation, priority shortcuts, physical numpad state |
| `folder/` | 7 | media list mutation, folder placeholder cards, breadcrumbs, back/forward history, scan polling, async folder-jump loading card (`loading.rs`) |
| `files/` | 9 | mark selection, file action menu, rename, clipboard/cut/copy/paste/delete, context menu, file-size probes, global file shortcuts, location (reveal/open-with) |
| `media/` | 8 | `load_media_internal`, async solo image/video loads, media swap placeholders, displayed-size maths, animated (GIF/WebP/APNG) controls, GIF seekbar, WebP fps |
| `solo/` | 4 | solo texture cache, LOD target sides, neighbour probing, neighbour preloading |
| `video/` | 11 | playback availability state, track popups, video navigation, vector icons, resume positions, seek gesture, seekbar, first-frame extraction, subtitle overlay |
| `manga/` | 41 | everything Long Strip and Masonry (and Gallery): layouts, uploads, demand accounting, preload, drawing, video tiles, scroll physics, playback safety gate, strip entry/return |
| `masonry/` | 2 | authoritative dimension bookkeeping + folder metadata snapshots |
| `window/` | 12 | layout application, display lookup, window rects, fullscreen transitions, dragging, autosize, title text, startup visibility, monitor queries, the floating zoom stage driver |
| `settings/` | 9 | settings window values/actions/widgets/rows/presets/tabs/modal/row capture menu |
| `stash/` | 10 | the Stash window: gallery, selection/rubber band, chips + context menu, keyboard navigation, hover video preview, details column, on-disk stash (`stash.tsv`) |
| `dialogs/` | 8 | delete/rename/exit modals, undo/redo confirmation, modal thumbnails and preview, View Metadata window, dialog window shell |
| `help/` | 3 | shortcut help labels and the Help tab |
| `diagnostics/` | 3 | FPS sampling, per-frame diag stats (the overlay itself is in `ui/`) |
| `fullscreen/` | 4 | per-image view memory, rotation/flip state, Long Strip reset/orientation |

Quick index of the hot entry points:

| Question | Location |
| --- | --- |
| What runs each frame, in what order? | `src/app/app_loop.rs` (`impl eframe::App::{logic, ui}`) |
| Where does a file get opened? | `src/app/media/load.rs` (`load_media`, `load_media_internal`) |
| Where is next/prev decided? | `src/app/navigation.rs` |
| Where is the solo texture uploaded? | `src/app/ui/texture.rs` (`update_texture`) |
| Where is the solo image painted? | `src/app/ui/draw_image.rs` |
| Where does floating scroll zoom live? | `src/app/floating_zoom.rs` (maths), `src/app/window/floating_zoom_driver.rs` (per-frame driver), `src/windows_zoom_stage.rs` (layered Win32 window) |
| Where is the whole strip/masonry frame painted? | `src/app/manga/draw_item.rs` — `draw_manga_mode`, per-tile `draw_manga_item` |
| Where does a manga tile get decoded? | `src/manga_loader/decode.rs` + `src/manga_loader/coordinator.rs` |
| Where is what-to-load-next decided? | `src/manga_loader/demand.rs` + `src/app/manga/demand.rs` |
| Where are keyboard shortcuts mapped? | `src/app/input/bindings.rs`, `src/app/input/actions.rs`, `src/app/input/shortcuts.rs` |
| Where is the settings window drawn? | `src/app/settings/tabs.rs` (`draw_settings_modal`) |
| Where is a new release found and installed? | `src/updater.rs` (version check, installer download/run), `src/app/update.rs` (chip + dialog) |
| Where does the GPU draw an image or a video frame? | `src/wgpu_shaders/scaling.rs` (`paint_scaled_image`), `src/wgpu_shaders/nv12_video.rs`, `src/wgpu_shaders/d3d_video.rs` |
| Where is a wgpu device loss handled? | `src/app/device_loss.rs` (`install`, `handle_gpu_device_loss`) |
| Where is the Stash window drawn? | `src/app/stash/draw.rs` (`draw_stash_modal`) |
| Where is a setting declared? | `src/settings_registry/table.rs` (one entry in `SETTINGS`) |
| Where is the video pipeline built? | `src/video_player/player_init.rs` + `src/video_player/create.rs` |
| Where is a video frame scaled? | `src/video_player/player_frames.rs` + `src/texture_upload.rs` |
| Where is a window moved/resized? | `src/app/window/*`, `src/window_geometry.rs`, `src/windows_env.rs` |
| Where is the metadata cache written? | `src/metadata_cache/writer.rs` |
| Where is a decode-size limit enforced? | `src/image_loader/budget.rs`, `src/image_loader/large_decode.rs`, `src/image_loader/memory_budget.rs`, `src/texture_upload.rs` |

Structural notes: multi-item fullscreen browsing is "manga mode" in code (`manga_*`/`manga_loader` covers **all three** strip layouts, not only Long Strip) with layouts `LongStrip`, `Masonry` and `Gallery` (a grid variant sharing the masonry code; `gallery_*` keys are legacy aliases for `masonry_*` entries — §12.3); **Windows packaging is NSIS-first**, WiX-era installs are migration targets only; **all third-party material lives under `LICENSES/`** — generated manifest `LICENSES/THIRD-PARTY.md`, SPDX texts beside it, dependency NOTICE files in `LICENSES/notices/`, and texts nothing in the tree references (the bundled GStreamer runtime's LGPL) in `LICENSES/extra/`. The manifest's links are relative to its own folder so the directory travels as one unit into the installer; `extra/` is a subfolder because `cargo tribute` prunes a flat file named after an SPDX id the tree does not use.

---

## 3. Startup to first paint (`src/app/bootstrap.rs`, `src/app/startup_prewarm.rs`, `src/app/window/startup.rs`)

> How the process boots, how the window knows its size before the window exists, and how the first real frame is revealed without a flash. Sizing is logical points, geometry is physical pixels, and the window stays DWM-cloaked until a final frame at the target rectangle has been presented.

### 3.1 Process entry (`src/app/bootstrap.rs::main`)

In order:

1. `--probe-video` short-circuit: `probe_video::requested_paths`, set `RIV_DIAG=1`, `install_panic_report_hook()`, `diag::init()`, `probe_video::run(paths)`, `exit(code)`. Deliberately not `mark_ui_thread()` — the probe blocks on purpose. `--probe-gpu` / `--probe-gpu-play` short-circuit the same way (`probe_gpu::requested`, `probe_gpu::run`), with a wgpu device held open for the duration.
2. `init_runtime_diagnostics()` (tracing filter from `RIV_LOG` / `RUST_LOG`, `RIV_PUFFIN`).
3. `install_panic_report_hook()` — the panic report goes to `%TEMP%\rust-image-viewer\panic.log`.
4. Windows only: `windows_env::refresh_process_path_from_registry()`, so a launch from an environment with a sanitized `PATH` still finds GStreamer.
5. `diag::init()` (chained after the panic hook on purpose), `video_player::mark_ui_thread()`, `async_runtime::init_runtime()`.
6. `Config::load()`, then `crate::app::apply_decoder_preferences_from_config(&config)` (immediately after load, `src/app/bootstrap.rs:84`, before the metadata cache is touched, so startup prewarm decodes with the configured decoder preferences), then `configure_metadata_cache_size_limit(...)` and `set_metadata_cache_enabled(false)` — the cache is turned on only after startup I/O.
7. Single instance (Windows): `FileReceiver::new()` + `single_instance::try_acquire_lock`. `Primary` keeps the receiver, `Secondary` forwards the path and returns `Ok(())` immediately, `Disabled` continues without it. **Bare-launch gotcha:** the whole block runs only inside `if let Some(file_path) = image_path.as_ref()` (`src/app/bootstrap.rs:92-98`), so a launch with no file argument logs "no media file provided; skipping file handoff" and returns `(None, None)` (`:116-119`) — a bare exe neither creates the mutex nor receives hand-offs, and a later file-open launch can become the primary while the bare window is still open.
8. Pre-window sizing (§3.2), `NativeOptions` (§3.3), `eframe::run_native` with `ImageViewer::new` (§3.4).

### 3.2 Pre-window sizing and startup prewarm

Sizing happens *before* `run_native` to avoid a flash of a default-sized window.

- **No file**: `startup_window_for_no_file` → centered 500×500, visible immediately, so drag and drop can still start a session.
- **Image**: `startup_prewarm::spawn_startup_image_prewarm(file_path, &config, screen_size)` (`src/app/bootstrap.rs:137-148`) spawns one detached `"startup-image-prewarm"` thread that probes the file once, reports display dimensions for pre-window sizing (fallback `(800, 600)`), then decodes the first image at the texture side the viewer will request (`ASSUMED_MAX_TEX_SIDE = 8192`) while eframe/wgpu start; it writes no metadata cache and no GPU/GStreamer state. Types `StartupPrewarmOutcome`, `StartupPrewarmReceiver`, `StartupImagePrewarm`, `PrewarmAdoption`; functions `spawn_startup_image_prewarm`, `run_startup_image_prewarm`, `register_prewarm_wake_callback`, `predicted_startup_scaling_mode`, `predicted_startup_scaling_tier`, `has_seeded_probe_for`, `discard`, `seed_dim_memo_from_prewarm`, `adopt_for_load` (`src/app/startup_prewarm.rs:26-52,64,126,185,201,278,291,299,306,338`). `init_viewer` registers the wake callback and seeds the dimension memo (`src/app/decode.rs:377-390`); `load_media_internal` adopts the receiver or falls back to a worker load (`src/app/media/load.rs:43,342,443,451,461,527,537`; `src/app/media/solo_load.rs:291-320` `start_image_load_or_adopt_prewarm`). The window sizes to 100% display or fit-to-screen, centers, starts DWM-cloaked (`start_visible = false`) until the decoded image has an uploaded texture and settled layout (`startup_ready_to_show(ctx)`, 2 s safety fallback); `show_window_if_ready` then places it synchronously at the decoded image's real size, computing `already_placed` and skipping `set_window_rect` when the live rectangle matches the target (`src/app/window/startup.rs:164-175`), and sending `Visible(true)` only if `is_window_visible(hwnd)` is false on Windows (`:187-198`, unconditional on non-Windows).
- **Video**: starts DWM-cloaked but on-screen at a centered 800×600 (`startup_window_for_video`, `start_visible = !gstreamer_available`); real placement waits for dimensions or first-frame readiness (`ImageViewer::show_window_if_ready`). The window is not parked at `(-10000, -10000)`, so OS and egui rect bookkeeping stay valid. `init_viewer` cloaks the HWND (`windows_env::set_window_cloaked`, `DWMWA_CLOAK`) before frame 1, because eframe calls `set_visible(true)` unconditionally after frame 1; startup then places the window with a synchronous `windows_env::set_window_rect` after `windows_env::clear_posted_window_rect`, so an async `WM_PLACE_RECT` queued earlier cannot overwrite the startup rectangle.
- **Deferred sibling solo probe**: `schedule_solo_probe_window` (`src/app/solo/probe.rs:189-200`) parks the request (`solo_probe_reschedule_pending`) while `!startup_window_shown || startup_window_cloaked`; `resume_deferred_solo_probe_after_reveal` (`probe.rs:173-185`) is called on reveal/uncloak (`src/app/window/startup.rs:213,241`).
- **Reveal**: `show_window_if_ready` returns true on the exact frame it sets `startup_window_shown` and arms `StartupRevealState`. Every later frame records `note_startup_reveal_frame_painted_live`: live physical client size compared against the target physical rectangle (2 px) when one is known, falling back to egui's content rect in points (`STARTUP_REVEAL_SIZE_TOLERANCE_PT = 2.0`); `maybe_uncloak_startup_window` runs at the top of the frame *after* one at the target size has swapped, with fallbacks `STARTUP_REVEAL_MAX_MISMATCHED_FRAMES = 3` painted frames or the `STARTUP_REVEAL_TIMEOUT = 150 ms` deadline, so an OS-clamped size cannot leave it cloaked. A reopened parked viewer arms the same state against its target rectangle (`parked_reopen_reveal_state` `src/app/exit.rs:16`, `StartupRevealState::for_physical_rect`). While cloaked, the cover, resize ghost, layout clamping, autohide and pointer logic skip the window, and the repaint scheduler never parks: it forces `startup-uncloak` while cloaked and `startup-preroll` (16 ms) until `startup_window_shown`. Startup reveal also waits for scaling shader warm-up readiness within its 2 s budget (`src/app/ui/zoom.rs:91-160`; exact 1:1 skips the fast wait, the heavy tier waits the heavy warm-up). Constants live in `src/app/window/startup.rs:8-10`.
- **Unknown**: small centered error window.

All values are **logical points**, matching `ViewportBuilder`; physical pixels here oversize the window on a scaled display and push the title-bar buttons off screen.

### 3.3 `NativeOptions`

`renderer: Wgpu` (`DX12` on Windows, `PRIMARY | GL` elsewhere), `wgpu_options` with `SurfaceConfig::LOW_LATENCY` (present mode from `config.vsync`), a `native_adapter_selector` that only considers adapters able to present to the window, and a `device_descriptor` requesting adapter resolution limits (`max_texture_dimension_2d`). `multisampling: 0`, `depth_buffer: 0`, `stencil_buffer: 0`, `with_decorations(false)`, `with_transparent(false)`, icon from `build_app_icon()` (Windows: `load_embedded_app_icon(256)` reads the icon resource already embedded by `build.rs` — `APP_ICON_RESOURCE: u16 = 1` — via `LoadImageW` / `GetIconInfo` / `GetDIBits`, falling back to `build_fallback_icon`, instead of a second `include_bytes!` copy in `.rdata`, `src/app/ui/app_icon.rs:32-170`; non-Windows keeps `include_bytes!("../../../assets/icon.ico")`), `with_visible(start_visible)`, min inner size 48×48, pre-computed inner size and position, `with_drag_and_drop(true)`.

The app draws its own title bar, so there are no native decorations. MSAA/depth/stencil are dropped because the frame is 2D UI plus a handful of media quads. On Windows the instance descriptor asks for `Backends::DX12` alone (`Backends::from_env()`, so `WGPU_BACKEND` still overrides): enumerating Vulkan loads `vulkan-1.dll` and every installed ICD and layer synchronously on the startup path, and every video path here is DX12 code — zero-copy D3D12 interop, DXGI memory/removal diagnostics — while GStreamer decodes through D3D12 anyway. The instance flags start from `InstanceFlags::from_build_config()` with `VALIDATION_INDIRECT_CALL` stripped (`src/app/bootstrap.rs:214-222`) before `.with_env()`, so `WGPU_VALIDATION_INDIRECT_CALL=1` still re-enables it. The selector ranks the DX12 adapters hardware-discrete first, then any non-CPU device, then anything DX12, and only falls through to a non-DX12 adapter if no DX12 adapter can present; the chosen adapter, backend and DX12-ness are logged once as `[gpu]`.

`windows_env::claim_taskbar_identity()` runs in `bootstrap::main` *before* any window exists and sets `SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID)`, the same id `packaging/nsis/installer.nsi` stamps on its shortcuts (`ApplicationID::Set`), so the taskbar groups a Start-Menu launch and a file-association launch under one button.

### 3.4 `ImageViewer::new` / `init_viewer` (`src/app/mod.rs`, `src/app/decode.rs`)

`init_viewer` stores the single-instance receiver and installs the wake callback, captures the runtime `max_texture_dimension_2d` from `wgpu_render_state.device.limits()` (falling back to 8192 when the backend cannot report limits), registers the prewarm wake callback and seeds the dimension memo from the probe (`src/app/decode.rs:377-390`), and installs `app::device_loss::install`.

WGSL pipelines: the **scaling fast tier is warmed on a background thread at device creation** (`start_fast_scaling_warmup`, called `src/app/decode.rs:281-285`; defined `src/wgpu_shaders/scaling.rs:830-891`), and the predicted heavy Lanczos3/Lanczos2 tier is warmed **concurrently** on a second thread using `predicted_startup_scaling_tier` (`src/app/startup_prewarm.rs:278`, called `src/app/decode.rs:260-268`). `ScalingPaintCallback::prepare` adopts the warm-up result or builds synchronously (`scaling.rs:991-1045`). NV12/D3D video pipelines still initialize lazily on their first `prepare` (`nv12_video.rs:620-621`, `d3d_video.rs:740-741`), so image startup never pays for the video pipelines.

`ImageViewer::new` receives the `Config` `bootstrap::main` already loaded, so the active preset file is read once per launch instead of twice. It configures the `Dark` and `Light` visual sets and applies `config.theme`, adjusts double-click timing, and issues the first `load_image` / `load_media_internal`. One `Visuals` per theme is installed up front by `theme::install_viewer_visuals` (`set_visuals_of(Theme::Dark, ...)`, `set_visuals_of(Theme::Light, ...)`) so a live theme switch is `ctx.set_theme(...)`, not a restyle: dark keeps egui's neutral dark widget surfaces, light uses the crisp popup/window palette. Neither theme carries the canvas background in `window_fill`/`panel_fill`: egui's default frame for popups, menus and tooltips (`Frame::popup`) fills from `window_fill`, so copying `background_rgb` there leaked it into the hamburger menu, breadcrumb popups and tooltips in dark mode. The main viewer paints `background_color32()` explicitly either way, so the picture keeps its own background colour in both themes.

### 3.5 Multi-monitor geometry

`src/window_geometry.rs` works in physical pixels and always asks the *window's own* display:

- Display detection uses the window centre, not its top-left, so a straddling window belongs to the display holding most of it.
- Fullscreen targets `rcMonitor`, maximize targets `rcWork` (keeps the taskbar).
- `clamp_into` keeps windows reachable on displays with negative coordinates: a window may overhang any edge of the work area, and is only pulled back when it lies entirely outside it. Size never changes, so a partially off-screen window stays where the user put it.
- Dragging across displays with different scale factors latches to the cursor and converts via inverse scale ratios (`src/app/window/layout.rs::track_display_scale_change`).

---

## 4. Frame loop (`src/app/app_loop.rs`)

> `impl eframe::App::ui` plus `logic` (which also runs for a minimized or occluded root window) is the heartbeat. The order is deliberate: consume async results, upload what matters, then draw the correct geometry once. Anything added to this path is paid every frame.

1. **Exit short-circuit.** Window close / confirmed exit / shortcut → `begin_fast_app_exit` (which DWM-cloaks and hides every top-level window this process's UI thread owns, then sets `should_exit`, before discarding media/textures, so no clear-color frames show before close); if `should_short_circuit_frame_for_exit`, send the close viewport commands and return. Before anything else, a lost `wgpu` device is checked first: `device_loss::device_lost()` closes the viewer instead of letting the first texture upload panic inside egui-wgpu (§10.8).
2. **Single-instance handoff** (`logic`, before the frame): a forwarded path is drained from the receiver, loaded, and the viewer un-minimized and focused before it shows. eframe skips `ui` while the root viewport is minimized or occluded, so polling it in the frame missed every request sent to a minimized window.
3. **Poll async completions** (`note_stage("update")` region): directory scan, solo probe results, solo media load, folder placeholder preview scans and thumbnail loads, focused manga-video load (skipped while in strip), audio track switches, `poll_updates` (the release check and a finished installer), file-size probes, then `ensure_current_file_size_label`. A Gallery/Masonry folder jump's background scan is polled here too (`poll_pending_folder_navigation`): its result is applied only if the jump is still the current one, and a superseded request is dropped.
4. **Sync geometry**: monitor size, `self.screen_size = ctx.content_rect().size()`, `track_display_scale_change`, `enforce_floating_window_buttons_on_display`.
5. **Minimized guard**: cancel any covered transition without uncloaking into a hidden window (`cancel_covered_transition_uncloak`), pause a playing video, return without requesting a repaint.
6. FPS sampling, lazy Windows CJK font install (only if the filename needs it), one-shot startup fullscreen, floating-window position tracking, drag-and-drop.
7. **Input** (`note_stage("input")`): `prepare_floating_zoom_stage_for_input` first (freeze and sync the layered zoom state, fire any split right-click), then `handle_input(ctx)` — the whole key/mouse/gesture layer; it can switch media, so it exits early when a modal or the file menu is open.
8. Exit re-check, `apply_pending_window_title`, `update_bottom_overlays_visibility`.
9. **Texture update** (`note_stage("texture")`): `update_texture(ctx)` — decode/upload the current media. This runs *before* layout because a video's first frame reveals its real dimensions.
10. **Floating zoom stage** (Windows): `drive_floating_zoom_stage` advances `Travelling` / `Settling` and commits layered frames (§12.9). While it owns the window it is DWM-cloaked, so egui skips the solo image and control layout for that frame, but the frozen media is still painted so both flip-discard backbuffers keep the picture.
11. **Transition step** (Windows): `step_transition_cloak` runs before this frame paints (§12.4). Once the previous frame counted as final at its target, it flushes and uncloaks the main window underneath the still-covering ghost; one painted frame (or 50 ms) later it hides the ghost. A 250 ms cap and a generation-tagged safety message bound the wait.
12. **Layout**: when `image_changed`, apply floating / maximized / fullscreen once, except when a fullscreen entry is already pending; deferred layout waits (`drive_pending_fullscreen_layout`, `drive_pending_floating_layout`) apply their fit only once the window has reached the target rectangle (120 ms bounded fallback).
13. **Draw** (`note_stage("draw")`): `draw_image`, then overlays in fixed order — video controls, manga video controls, manga zoom bar and toggle, FPS overlay, file action context menu, delete/rename modals, settings window, help, and the full-screen folder-jump loading card while a Gallery/Masonry scan has outlived the navigation delay. The title-bar cluster reserves room for the update chip before layout (`update_chip_width()`), so the chip appearing never shifts the buttons.
14. **Repaint schedule** (`note_stage("schedule")`): 0 ms while animating, 7 ms under masonry navigation, 16 ms while placeholders/queues are live, slower for background decode, a deadline for a timed UI auto-hide, and a long idle wait otherwise. An active floating-zoom stage keeps repainting through `Travelling` and `Settling`, but idles in ~8 ms slices during the 60 ms settle grace so a scroll burst never pays a cloak/uncloak round trip. An active covered transition keeps 8 ms frames coming until its reveal lands. The event loop still wakes on input, so "idle" costs nothing.
15. **Diag and frame count** (`note_stage("present")`): just before Present, `note_transition_cloak_frame` counts this frame for an active covered transition only when it is final for the new layout and the live window rectangle matches the target within 2 px (the counted frame is presented after this call, which is why step 11 can never uncloak before it is on screen). Then, when `diag::enabled()`, build `diag_frame_stats` (backlog, visible count, uploads, TTV samples) and emit one frame record.

### 4.1 Folder browsing chrome

Fullscreen manga modes can show a breadcrumb bar under the title bar: back/forward/up, clickable path segments, child-folder popups, and drive roots. History is bounded (`FOLDER_NAVIGATION_HISTORY_MAX_ENTRIES = 256`, popup max items 10, popup max depth 3, hover grace 220 ms; `src/app/mod.rs:2113-2119`). Visibility persists as `show_breadcrumb_bar`. A folder jump stores the travel position (and a masonry metadata snapshot) so returning restores scroll context. In Gallery/Masonry the jump itself is resolved off the UI thread: a cache hit applies immediately, otherwise `PendingFolderNavigation` holds the scan's receiver while the previous folder stays fully rendered. After `solo_navigation_loading_delay_ms` (default 500 ms) the full-screen card (`Loading folder...`, the folder name, `Scanning images and videos`, a spinner and **Back**) is drawn; Back or Esc drops the request and leaves the folder, list, selection, scroll and breadcrumb history untouched, and a late result is discarded because every new jump clears the previous receiver. Address-bar file opens stay synchronous (`navigate_to_breadcrumb_directory_sync`) so the requested file can be selected and opened in the same call, and a history arrow restores its history index only when the scan finishes on the folder it asked for. Each crumb's child-folder popup carries its own persistent id and sets its own width from that parent's longest label: egui measures a popup area once per id and then keeps that width while it stays open, so a shared id let one folder's long name size every other folder's list.

The same bar text answers a right-click with a Copy menu (`src/app/ui/chrome_text.rs`): `Copy` on a title-bar text segment, `Copy Path` / `Open Path` on the file name and on a crumb's folder. The title bar deliberately is not egui-selectable — egui drops its label highlight on the next press and its settled report does not survive the right-click that opens the menu — so the bar records each segment's rect and text as it draws them, runs click/drag detection itself (double- and triple-click still come from egui's gestures) and keeps character ranges, which is what both the painted highlight and `Copy` read. `copy_path_separator` decides whether `Copy Path` writes `/` or the native separator.

Code: `src/app/folder/list.rs` (list + travel), `src/app/folder/browse.rs` (cards, placeholders, drive roots), `src/app/folder/breadcrumbs.rs`, `src/app/folder/history.rs`, `src/app/folder/loading.rs` (pending scan + loading card), `src/app/folder/scan.rs`.

---

## 5. Solo media pipeline (`src/app/media/`, `src/app/solo/`, `src/image_loader/`)

> Solo = `Mode::FloatingSolo` or `Mode::FullscreenSolo` — the single-item view, not "floating only". Its pipeline is dimension memo → LOD texture side → decoded-image cache → solo texture LRU → `texture_upload` → `wgpu_shaders`. Video carries a live `VideoPlayer`; a retained frame from the previous item stays painted as a placeholder while the next file loads.

### 5.1 `load_media_internal` (`src/app/media/load.rs`)

1. Reset pending masonry metadata preload; clear any pending media load and video-thumbnail placeholder; clear a superseded `startup_prewarm_rx` (`load.rs:527,537`).
2. Start an async file-size probe (the title bar must not call `fs::metadata` per frame).
3. Compose and truncate the window title.
4. Determine `MediaType` up front.
5. Optionally capture a placeholder texture of the currently visible media.
6. Drop the old textures/state, restoring the placeholder if the transition should stay visible.
7. Reset or defer zoom/pan/rotation depending on whether a placeholder is retained.
8. Resolve the same-folder list from `MediaDirectoryIndex`; on a miss keep a one-item list and start an async scan; preserve/re-seed the prewarm dimension memo (`load.rs:43-47,338-343`).
9. Route into the image path (`start_image_load_or_adopt_prewarm` in `src/app/media/solo_load.rs:291-320`, adopting the prewarm receiver at `load.rs:461`) or the video path.

### 5.2 Directory indexing (`src/media_index.rs`)

- `lru::LruCache`, 64 directories by default (`src/media_index.rs:11`).
- A known directory mtime revalidates after **250 ms**; an unknown mtime uses **2 s** (`:12-13`).
- A miss spawns a background `jwalk` scan; the UI keeps the current item navigable meanwhile.
- Scans are anchored to the cached directory key so folder-navigation entries do not trigger child-folder scans.

### 5.3 Placeholder strategy

Something meaningful stays on screen while the destination warms up. Sources, in priority: a mode-switch placeholder captured when leaving strip/masonry; the currently visible solo frame when navigation should not flash blank; a cached video first-frame thumbnail while the live player starts; a decoded-image cache entry; during seamless video handoffs, the live texture itself. Code: `src/app/media/swap.rs` (capture/drop/freeze), `src/app/ui/texture.rs` (apply).

The retained placeholder is never mutated in place: an upload allocates a fresh texture when the slot is the retained placeholder, a streamed-frame sentinel (`texture_frame == usize::MAX`), or a handle shared with `solo_image_texture_cache` (whose entry would otherwise go stale). Its dimensions drive drawing, hit-testing, zoom math and the mode-switch camera while it is visible, view state is not saved under an incoming path while it owns the camera, and a completed still frame keeps it on screen until `update_texture` uploads the new frame, so a same-frame Next/Prev still captures the visible view.

Next/previous navigation is the case where the frame must not be replaced: the previous image stays painted and a playing video keeps playing until the next file is ready, and only after `solo_navigation_loading_delay_ms` (default 500 ms) does a translucent spinner + `Loading next image/video...` pill appear over it (`solo_navigation_loading_overlay_opacity`, default 33%) instead of a black background.

### 5.4 Solo image path

1. Compute the expected display size, then a texture side through the shared LOD buckets (`LOD_SIDE_BUCKETS`, 15 entries — §6.8), clamped to source size and `max_texture_side`.
2. Try `decoded_image_cache` — `moka::sync::Cache<String, Arc<CachedDecodedImage>>` (`src/app/mod.rs:284`, built `:1418-1424`), key `cache_key::key(path, KeyScope::TextureSide(side))` (`src/cache_key.rs:19-27`), weigher `ImageFrame::memory_bytes() + 256`, stamped with `FileStamp`: **`DECODED_IMAGE_CACHE_MAX_BYTES = 768 MiB`** (`src/app/cache_state.rs:8`), **`DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES = 256 MiB`** — entries above 256 MiB skipped (`cache_state.rs:12`; skip checks `src/app/solo/textures.rs:383` and `src/app/workers.rs:568`; pinned by `src/app/tests.rs:10338`). `CachedDecodedImage { stamp, first_frame: ImageFrame, original_width, original_height, stream_kind }` (`cache_state.rs:34-41`); GIFs are never served from it (one cached frame breaks animation); invalidated on metadata toggles (`src/app/metadata.rs:31`).
3. Otherwise ask `MediaLoadCoordinator` for an async first-frame decode, which directly captures JPEGs (never having to re-encode the raw buffer) rather than placing them in the cache. The startup prewarm may supply the first decode instead of the coordinator (`src/app/media/solo_load.rs:291`).

Details that matter:

- Animated WebP shows its first frame immediately and streams the rest (`webp_stream.rs`).
- A small LRU of solo textures (`SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES = 8`, `src/app/mod.rs:1975`; budget `SOLO_IMAGE_TEXTURE_CACHE_BUDGET_BYTES = 768 MiB`, `:1979`, enforced `src/app/media/swap.rs:199-203`) makes neighbour preloads pay off; entries are keyed `cache_key + side`. A cached entry is rejected and evicted when its GPU handle size no longer matches the recorded dimensions (an in-place upload from another file), and LOD refresh is skipped while a retained placeholder supplies the display dimensions.
- Non-animated images can request a higher-LOD refresh when zoom or viewport grows; refresh work that would not visibly improve is skipped, and a refresh may preserve the current view. A refresh is a background load (`start_async_image_lod_refresh` marks it silent), so it never flashes the Solo loading overlay; only a foreground open or next/previous navigation can show it, and the silent Solo video upgrade is excluded the same way.
- Floating-mode LOD considers the live zoom target so animated zooming keeps stable buckets.
- Code: `src/app/solo/textures.rs`, `src/app/solo/lod.rs`, `src/app/ui/texture.rs`, `src/app/cache_state.rs`.
- **0.5.9 solo detour (`b594648`, `6587c8d`):** a Solo Fullscreen survives a floating detour — titlebar restore from solo fullscreen exits to floating remembering solo fullscreen and maximizing again re-enters `FullscreenSolo` instead of the strip; the strip-return latch stays for the explicit return (§12.1, §12.4).

### 5.5 Solo video path

`start_async_video_load` (`src/app/media/solo_load.rs`) builds `VideoPlayer` on a worker through `MediaLoadCoordinator`; in parallel the solo-probe system supplies a first-frame thumbnail. When the player lands (`poll_pending_media_load`): install it, store dimensions in the metadata cache, reapply floating/fullscreen layout, then keep frames flowing through `update_texture`. A tile-sized player opened from Masonry or Gallery is the same load plus a staged swap to source resolution — §10.7 describes that handoff. A video texture remembers its source path and refuses to be reused for a different file.

### 5.6 Solo neighbour probing (`src/app/solo/probe.rs`)

`solo_wrapped_index_with_offset`, `build_solo_probe_offsets`, `schedule_solo_probe_window`, `poll_pending_solo_probe`, `preload_cached_solo_image_textures_for_current_neighbors`:

- depth from the current visible-item equivalent, biased around the current index,
- neutral vs momentum depth (`SOLO_FULLSCREEN_PRELOAD_NEUTRAL_DEPTH = 6`, `SOLO_FULLSCREEN_PRELOAD_MOMENTUM_DEPTH = 12`; texture-ready depths 2 / 4),
- momentum lingers for `SOLO_PRELOAD_MOMENTUM_LINGER = 1200 ms`,
- GIFs are skipped for the single-frame cache path,
- the coordinator is latest-only: a new request cancels the older one,
- probing is deferred until the startup reveal (`solo_probe_reschedule_pending` while `!startup_window_shown || startup_window_cloaked`; `resume_deferred_solo_probe_after_reveal` — §3.2).

---

## 6. Multi-item fullscreen: Long Strip and Masonry (`src/manga_loader/`, `src/app/manga/`, `src/app/masonry/`)

> Both fullscreen layouts — plus Gallery, a grid layout that shares the masonry maths — run one pipeline: stable per-index dimensions → visible/near-visible set → display-sized requests → pinned visible cache → bounded background decode → budgeted uploads. `MangaLoader` (`src/manga_loader/loader.rs:36`) serves Long Strip, Masonry and Gallery; code prefix `manga_*` covers all three, not only Long Strip.

### 6.1 `MangaLoader` (`src/manga_loader/`)

| Concern | File |
| --- | --- |
| Module map | `mod.rs` |
| Video-probe permits + per-index cooldown | `probe_gate.rs` |
| Capacity, queue and delay constants | `limits.rs`, `budget.rs`, `constants.rs` |
| Retry / probe-blocked / revive state machines | `states.rs` |
| Dimension probing helpers | `probe_dims.rs` |
| Diag tracing (`RIV_MANGA_TRACE`) | `trace.rs` |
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
| Tests (74, 1 ignored) | `tests.rs` |

### 6.2 Unified `Demand` / `DemandPlan`

Hand-sequencing preload ranges from the UI is gone. `MangaLoader::demand(&Demand)` takes the current UI state (visible indices, anchor, layout, LOD target side, filters, scroll direction) and returns a `DemandPlan` (prefetch capacity hint, pinned set). `take` then hands decoded textures and dimension updates back on the UI thread. One call per frame decides everything — see `queries.rs::demand_outstanding` for "is the pump needed" and `take.rs` for the result drain. Types: `Demand<'a>` (`demand_types.rs:37`), `ScreenView<'a>` (`:80`), `DemandPlan` (`:178`); `DecodedTile` (`tiling.rs:18`), `TiledMangaTexture` (`texture_cache.rs:86`).

### 6.3 Bounded worker topology

- decode queue: `src/work_queue.rs`, bounded by the screen's keep window and capped at `MAX_PENDING_REQUESTS = 512` (`limits.rs:63`);
- decoded result mailbox: `MAX_PENDING_UPLOADS = 128` (`limits.rs:37`);
- dimension request/result channels: 64 each; dimension batch 64;
- decode workers: a dedicated `rayon::ThreadPool` of `decode_worker_thread_count()` threads — `available_parallelism - 2`, clamped to 1-6, each set `THREAD_PRIORITY_BELOW_NORMAL` at start (`ctor.rs`), so background decodes never compete evenly with the UI thread, thumbnails or the global rayon pool;
- dimension probes: their own `manga-dimension-worker` OS thread (`ctor.rs`), never a `decode_pool` slot — a folder of slow video probes used to occupy every decode worker and starve the tiles that needed a thumbnail;
- large buffers a decode is done with are released through `defer_large_drop`, a single `bg-large-dropper` thread, so a `VirtualFree` of a 100 MiB frame never runs on the UI thread.

The decode queue is not a FIFO channel. It is a shared `WorkQueue` the UI thread re-keys while work waits, so a bounded channel can no longer wedge a visible tile behind a scroll burst — the reason the old 256/128 channels were replaced. Plus the UI-side decoded mailbox (`MANGA_DECODED_MAILBOX_MAX_ITEMS = 64`, `MANGA_DECODED_MAILBOX_MAX_BYTES = 512 MiB`, `src/app/mod.rs:1948,1952`; trimmed `src/app/manga/mailbox.rs:276-280`), which keeps speculative results off the draw path.

### 6.4 Dimension-first layout

Layout must be correct before textures exist, so dimensions are cached independently of decode: batch lookup from `metadata_cache` on list change; the first visible chunk is probed eagerly, the rest in the background; masonry can defer a layout invalidation while the user is moving and flush it after settling.

If probing stalls, `seed_fallback_dimensions_for_range` plants conservative sizes (`FALLBACK_IMAGE_DIMENSIONS = (1200,1600)`, `FALLBACK_VIDEO_DIMENSIONS = (1920,1080)`, `constants.rs:42,45`) so the warm-up overlay finishes; real probes replace them later. Every planted or guessed size is also recorded in `fallback_dimension_indices`, which is what keeps a guess from becoming a fact: `dimension_cache` rejects a fallback that would overwrite a real probe, a deferred or empty video decode never writes `1920x1080` at all, and `activate_masonry_authoritative_dimension_lock()` refuses to lock while `has_fallback_dimensions()` is still true — so the folder metadata snapshot is never persisted from invented geometry, and the layout cannot freeze on a guess. Warm-up pauses when leaving masonry, resumes when the list signature is unchanged. The warmup modal's minimize keeps the batch tick advancing while minimized, so background probing continues instead of stalling until restore; its close pauses into Gallery with the probed dimensions persisted to the folder snapshot, so re-entering Masonry resumes the warmup where it left off (`cancel_masonry_metadata_preload_to_gallery` in `src/app/manga/preload_meta.rs`).

Code: `src/manga_loader/dim_base.rs`, `src/app/masonry/dim_cache.rs`, `src/app/manga/preload_meta.rs`.

### 6.5 Directional prefetch

Look-ahead `2×`, look-behind `1×` visible equivalents; floors 12/6, caps 256/128 (`limits.rs:67-84`). Strip uses *fractional* visible equivalents so three partially visible tall pages do not inflate the window.

### 6.6 Screen priority

What the viewport shows always wins, and it wins on the frame the viewport moves, not on the next throttled preload pass:

- **Bands** (`limits.rs:44-59`): visible-repair `-200_000`, jump destination `-150_000`, on-screen `-100_000 + rank`, speculative `>= 0`. `rank` is the visible tile's position in serve order.
- **Serve order** (`src/app/manga/spatial.rs::manga_visible_serve_order`, `:257`): visible tiles ordered by their on-screen top, reversed while scrolling down, so the row the viewport is about to reveal is decoded first.
- **Heartbeat** (`src/app/manga/demand.rs::manga_retarget_pending_loads`, `:734`): every frame whose visible set changed re-keys the whole pending queue from the current screen (`src/manga_loader/prefetch.rs::retarget_pending`, `:502`). Queued work is never decoded at a stale priority.
- **Drop radius**: pending work outside the keep window — the prefetch window plus `SCREEN_DROP_RADIUS_SCREENS = 2` viewports on each side — is removed instead of decoded, and its `loading_indices` mark is cleared so the tile re-requests itself when it comes back. A fling therefore stops paying for the region it left behind, and nothing is lost permanently.
- **`loading_indices` invariant**: the mark is inserted *before* `scheduler.submit()` wakes the coordinator, and `coordinator_loop` holds an RAII guard that clears it on every exit path. The reverse order let a fast worker finish and remove a mark that the submitting thread had not written yet, stranding the index as "loading" forever — a permanently blank tile.
- **Worker side** (`src/manga_loader/coordinator.rs`): the coordinator dispatches one slot at a time (not one whole `num_threads` wave), lowest priority first. An on-screen head is decoded on the coordinator thread itself so it starts even while every pool thread is still busy with the previous wave. A deeper batch would only make queued work staler before a worker could start it.

The same policy runs the folder-placeholder thumbnail workers (`src/app/workers.rs`): the draw path re-keys every card it paints to the top band ordered by screen position, and `folder_placeholder_thumbnail_refresh_priority` demotes cards that stopped being painted and drops the ones that have been off screen longer than `FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_DROP_AFTER`.

Home/End jumps and scrollbar drags take the `prime` path: the destination is a `PRIORITY_JUMP_TARGET` request and nothing is cancelled. In-flight and queued decodes for the region left behind still complete into the texture cache, and scrolling back to them is a redraw. Only navigation that leaves manga mode entirely (exit, returning from a strip, a list change) calls `cancel_all` and bumps the generation.

### 6.7 Self-healing visible tiles

Recovery path when the UI shows a placeholder but the loader believes the index is satisfied:

- `RetryRepair::{None, ForceReload, ResetState}` — plain retry, quality upgrade, stall heal.
- `ResetState` clears in-flight bookkeeping so a hung decode cannot block the tile forever.
- Retry backoff 250 ms → 4000 ms, at most 3 attempts; the per-index count lives in `backoff.rs` and both `request_visible_retry()` and `RetryRepair::ResetState` preserve it (a corrupt file must be allowed to stay failed, §10.7).
- A stalled placeholder heals after `MANGA_PLACEHOLDER_STALL_RETRY_MS = 900 ms` (`src/app/mod.rs:2018`).
- Texture miss heal: after `MANGA_TEXTURE_MISS_HEAL_AFTER = 1500 ms`, at most `MANGA_TEXTURE_HEAL_MAX = 3` per `MANGA_TEXTURE_HEAL_WINDOW = 30 s` (`mod.rs:2031,2051,2053`).
- Spinner appears after `MANGA_PLACEHOLDER_SPINNER_AFTER = 300 ms`, capped at 64 per frame (`mod.rs:2034,2037`), and stays on from the grey placeholder through the low-resolution preview until full quality or native resolution lands: `manga_texture_missing_since` is one continuous timer for both cases, so a quality upgrade no longer restarts the wait and flashes the spinner off and on. The timer wakes the idle loop at the threshold, and the spinner rect is clamped to the clipped tile.

Code: `src/manga_loader/retry.rs`, `src/manga_loader/retry_visible.rs`, `src/app/manga/demand.rs`.

### 6.8 LOD buckets and target sides

Shared buckets in `src/manga_loader/constants.rs:37-40` — **15 entries**: `96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 2560, 3072, 4096, 5120, 6144`. Requests round up to the next bucket, are clamped to source size and `max_texture_side`, and the loader tracks the highest side loaded per index to skip redundant work.

Policy knobs in `ImageViewer` (`src/app/mod.rs:1983-1999`):

- `MANGA_DYNAMIC_TARGET_MIN_SIDE = 192`, `MANGA_DYNAMIC_TARGET_OVERSCAN = 1.35`
- masonry floors `MANGA_MASONRY_DYNAMIC_TARGET_MIN_SIDE = 96` (`MANGA_MASONRY_DYNAMIC_TARGET_DENSE_MIN_SIDE = 64`)
- upgrade hysteresis `MANGA_TEXTURE_UPGRADE_MIN_DELTA_SIDE = 64`, `MANGA_TEXTURE_UPGRADE_MIN_RATIO = 1.12`; masonry `MANGA_TEXTURE_UPGRADE_MASONRY_MIN_DELTA_SIDE = 96`, `MANGA_TEXTURE_UPGRADE_MASONRY_MIN_RATIO = 1.24`

Code: `src/app/manga/lod.rs`, `src/app/manga/masonry_lod.rs`, `src/app/manga/upload.rs`.

### 6.9 Masonry quality refinement

During movement, masonry caps target sides and defers invalidations; once motion settles a visible-only refine pass sharpens tiles: `MASONRY_QUALITY_REFINE_SETTLE_MS = MANGA_SETTLE_DEBOUNCE_MS = 600` (it used to be 45 ms), `MASONRY_QUALITY_REFINE_MAX_FRAMES = 12` (`src/app/mod.rs:2008-2012`). The refine pass is what turns the cheap navigation-sized tiles of a sweep into sharp ones, so it may only start once `manga_settle_debounce_remaining()` is `None` and no navigation, deferred mipmap work or metadata preload is still in flight. Held freehand autoscroll is tracked separately from wheel/drag so the loader's visible index stays in sync after large jumps.

`manga_navigation_active_for_heavy_work()` (`src/app/manga/visible_index.rs`) is the single "is the viewport moving" predicate the whole policy hangs off: a scrollbar drag, autoscroll, wheel input within `MANGA_WHEEL_NAV_GRACE_MS = 150 ms` (`mod.rs:2006`), a pan, a zoom held down, an unsettled scroll target (`> 0.25 px`), a seek drag, or a GIF scrub. Heavy work (uploads, refine passes, mipmap upgrades, folder-card thumbnails) stands down while it is true.

Standing down is not the same as being woken up again, so `manga_settle_upgrade_wake()` in the same file returns how long the idle loop may sleep before the policy flips: the scrollbar and autoscroll motion windows *and* `manga_settle_debounce_remaining()`. Without the debounce term the loop parked through the moment settle expired and the Stage-2 full-quality upgrade never started, leaving visible tiles at preview resolution until something else asked for a repaint — the symptom showed up after `End`/`Home` jumps, scrollbar drags and pans, all of which leave the loader idle with the debounce still running.

Settling is a numeric contract, not only a policy one. The wheel spring (`manga_tick_wheel_scroll_animation`) and the inertial lerp (`manga_tick_scroll_animation`) integrate in `f64` although the UI struct keeps `manga_scroll_offset`, `manga_scroll_target` and `manga_scroll_velocity` as `f32` (`src/app/manga/scroll_input.rs`): at deep offsets (≳ 2^16 px) one `f32` ULP is coarser than `INTERIOR_SNAP_POSITION_EPSILON = 0.05`, so an `f32` spring stalls exactly one ULP from its target with velocity `≈ ω·ULP/2`, never satisfies the epsilon test, and returns "still animating" forever. `manga_scroll_exact_offset: Option<f64>` carries the exact position; it auto-resyncs from the `f32` field whenever anything else writes that field (layout clamp, scrollbar drag, tests) and is cleared on stop and on settle. Boundary snapping keeps its `max_scroll·EPSILON·4` tolerance because there the target is itself unrepresentable; interior targets use the flat epsilon only. Any never-settling spring leaves `manga_navigation_active_for_heavy_work()` true forever — navigation LOD stays pinned, refine is deferred, the 150 ms wheel grace never expires — so this is what keeps the policy above honest at the bottom of a very long strip. In the same spirit, a resident paused Solo player no longer takes the repaint slot (`app_loop` only honours `video_player.is_some()` outside manga mode), which had been skipping `manga_settle_upgrade_wake()`, the spinner wake and the demand wake.

### 6.10 GPU upload discipline

Decoded payloads never touch a texture from a worker: results land in the UI mailbox; uploads are sorted into visible / near-visible / far bands; the batch size adapts to backlog, measured p95 upload cost and FPS (base 6, min 3, max 20 — `MANGA_UPLOAD_BATCH_BASE/MIN/MAX`, `src/app/mod.rs:1942-1946`); soft budget `MANGA_UPLOAD_P95_SOFT_BUDGET_MS = 4.5`, hard `7.5` (`mod.rs:1957,1959`); masonry navigation forces the minimum batch; every upload goes through `texture_upload::upload`.

Two budgets stop a pass from owning the frame, both scaled off the display's frame period (`current_frame_budget_ms()`) so a 144 Hz monitor gets proportionally less work per frame than a 60 Hz one: a **wall-clock budget** (`manga_inline_upload_budget_ms`) of 25% of a frame clamped to 0.8-2 ms while navigating and 45% clamped to 1.8-6 ms when idle; an **RGBA byte budget** (`manga_upload_byte_budget`) of 1 MiB per frame-budget millisecond clamped to 4-14 MiB while navigating and 1.6 MiB/ms clamped to 6-24 MiB when idle, checked against the queue as it drains. If the previous VSync-paced frame that uploaded textures already ran past 1.35× the frame period (which includes `SwapBuffers`), `manga_should_backoff_uploads` skips uploads for one cooldown frame instead of adding another pass to an already late frame.

Code: `src/app/manga/mailbox.rs` (batch limit), `src/app/manga/process_loads.rs`, `src/app/manga/video_textures.rs`.

### 6.11 `MangaTextureCache`

Pinned set (`HashMap`, visible indices) plus unpinned LRU. A plain LRU would evict on-screen tiles. Retention is a byte budget (`texture_cache_vram_limit_mb`, default **1024 MiB**, `src/config/defaults.rs:120`, `manga_loader/budget.rs:46-48`, applied with `set_max_bytes`): entries are released least-recently-used and only when the resident bytes (uploaded textures plus the CPU sources kept for tiled pages) exceed it. The per-frame evict-all-the-time path is gone, so a returning tile that still fits is redrawn instead of decoded again. `cache_capacity_target` in `src/manga_loader/prefetch.rs` survives only as a prefetch/preload sizing hint (clamped to `MANGA_CACHE_MIN_ENTRIES = 64` … `MANGA_CACHE_MAX_ENTRIES = 1024`, `budget.rs:36,38`); `MASONRY_CACHE_BUDGET_BYTES_IDLE = 768 MiB` (`:41`) and `MASONRY_CACHE_BUDGET_BYTES_NAV = 512 MiB` (`:43`, used `prefetch.rs:152-154`) clamp prefetch sizing. The byte budget is the only eviction trigger — there is no entry-count ceiling, so a folder whose tiles fit stays fully resident however many items it has.

Resident bytes are a running total updated by every insert, remove, texture replacement and tiled-slot GPU upload/release, so each budget check is O(1) instead of summing every cached entry per upload. Tiled slots are only mutated through `set_tiled_slot_gpu` and `evict_tiled_*` for the same reason; the cache tests compare the total against a full recomputation.

A page too tall for one texture is a `TiledMangaTexture`: the CPU source is kept in `MangaTileSlot`s and each visible strip is uploaded on demand, so the entry's resident bytes are the uploaded tiles *plus* the CPU source the rest of the strips will come from. That CPU copy is what makes a tall page re-upload instead of re-decode, and it is why those bytes count against the budget here rather than only the GPU side. Types: `MangaTextureEntry` (`texture_cache.rs:98`), `MangaTextureKind` (`:92`), `TiledMangaTexture` (`:86`), `MangaTileSlot` (`:77`).

### 6.12 Tall-page vertical tiling (`src/manga_loader/tiling.rs`)

An 800×20000 webtoon page does not fit one GPU texture. Squeezing it into `max_texture_side` would shrink an 800 px-wide strip to 164 px, so the page is decoded once at full width and cut into horizontal strips instead:

- `should_tile_vertically(width, height, max_texture_side)` triggers when `height > max_texture_side`, or when `height > MANGA_TALL_TILE_MIN_HEIGHT = 4096` **and** `height >= 2 × width` (`MANGA_TALL_ASPECT_RATIO = 2`) — so a 4096×2160 image stays one texture (`tiling.rs:7,11,14`).
- `compute_tall_tiled_dimensions` caps only the **width** (`target_width_side.min(max_texture_side)`) and then clamps total RGBA bytes, which is what keeps a tall page sharp edge to edge.
- `slice_rgba_into_vertical_tiles` cuts strips of `MANGA_TILE_HEIGHT = 2048` px into `DecodedTile { y_start, height, color_image }` on the decode thread, and `rgba_slice_to_color_image` builds each strip's `egui::ColorImage` there too rather than on the UI thread.
- Uploading and evicting strips is `visible_tile_range` / `eviction_keep_tile_range` plus `MangaTextureCache::set_tiled_slot_gpu` / `evict_tiled_*`, driven by the same screen bands as any other texture.

A single decoded page therefore never exceeds `MAX_UPLOAD_RGBA_BYTES` (256 MiB, `src/texture_upload.rs:18`) as one payload, and the memory a tall page really costs is spread across the strips that are on screen.

### 6.13 Layout caches

- Long Strip: cumulative Y-offset vector (index → start/end) plus cached total height.
- Masonry: per-item absolute slot rectangles, aspect-fit display rect inside each slot, cached content height.
- Both can build a `manga_spatial` index from those bounds, and both rebuilds are measured separately (`MasonryLayoutRebuildMs`, `MasonrySpatialRebuildMs`).
- The grid layout cache is keyed by layout kind (`masonry_layout_is_gallery`, `src/app/masonry/dim_cache.rs` snapshot field `layout_is_gallery`): restoring Gallery with a cached Masonry layout (or the reverse) invalidates it instead of reusing rects from the other kind, and a video-resume traversal rebuilds when discovered dimensions changed or the restored kind differs.
- Video tiles use *source* dimensions for bounds; downscaled output frame size never feeds back into layout.

### 6.14 Video-thumbnail probe gate and revive windows

First-frame extraction opens a real pipeline that seeks and prerolls; unconstrained probes saturate disk and worker pools. `src/manga_loader/probe_gate.rs` (`:39-50`) enforces:

- permits between `MIN_CONCURRENT_VIDEO_PROBES = 2` and `MAX_CONCURRENT_VIDEO_PROBES = 8` — both are constants, the max is not derived from core count,
- condvar acquisition with `VIDEO_PROBE_ACQUIRE_TIMEOUT = 400 ms`,
- on timeout the worker degrades to cheap shell/fallback dimensions instead of parking,
- a per-index `VIDEO_PROBE_COOLDOWN = 5 s`,
- RAII `VideoProbePermit` threaded from first-frame extraction into dimension probing, with a thread-local depth so one tile cannot take two permits.

A failed or timed-out thumbnail does not burn retry budget: it parks the pump and opens a **revive window** (`revive.rs`) after 1 s, doubling, **at most `VIDEO_THUMBNAIL_REVIVE_MAX = 2` revives** (`states.rs:68`; base `VIDEO_THUMBNAIL_REVIVE_BASE_DELAY = 1 s` at `:64`, `VIDEO_THUMBNAIL_REVIVE_MAX_DELAY = 10 s` at `:66`; effective delays 1 s then 2 s because revives stop at 2, so the 10 s ceiling is unreachable today). `VideoReviveState::note_revive` / `delay_for_revives` live in `states.rs`; `revive.rs:43,55,92,109` checks `state.revives < VIDEO_THUMBNAIL_REVIVE_MAX`. Only an open window schedules a wake-up, a refused window is not demand, and a live decode is never revoked. Hover can accelerate a revive (`accelerate_video_thumbnail_revive`); the UI's parked wake-up polls at 250 ms (`MANGA_DEMAND_PUMP_INTERVAL = 100 ms`, `src/app/mod.rs:2028`, wake capped at 250 ms). `is_retry_settled(index, is_video)` reads the same ceiling (§10.7).

### 6.15 Cache preservation across a solo round-trip (0.5.9: `51cff7b`, `6587c8d`)

- On a strip → floating/solo toggle, `src/app/app_loop.rs:520-529` always calls `manga_suspend_runtime_for_solo_fullscreen()`, which suspends every strip layout's runtime cache instead of clearing it (`src/app/manga/strip_return.rs:52-61`) and calls `mark_masonry_runtime_cache_resident()` (`src/app/files/mark_selection.rs:103`) recording that the cache belongs to the exact folder list; `has_resident_masonry_runtime_cache` (`src/app/media/swap.rs:9`). Previously the cache was cleared unless `mode_before_toggle.is_grid() || has_resident_masonry_runtime_cache()`.
- Strip entry (`src/app/manga/hit_test.rs:100-175`) captures `strip_entry_placeholder_path` and `preserved_strip_cache = has_resident_masonry_runtime_cache()`; refreshes the media list only if the current path is missing, the directory changed, or no preserved cache exists (`:113-124`); re-arms the strip-entry placeholder index/path after a refresh (`:127-138`); skips `loader.prime_dimension_cache` when the preserved cache carried exact dims (`:165-166`). Solo entry from strip (`hit_test.rs:299-306`) suspends rather than clears.
- `src/app/manga/draw.rs:1484-1490`: the strip-entry placeholder counts as renderable only while its matching texture/video surface exists. `src/app/manga/runtime.rs:158+` has `manga_media_type_for_current_media`; the redundant video/animation resume-map clearing helper was removed.
- Tests: `long_strip_floating_roundtrip_preserves_cache_and_entry_placeholder` (`src/app/tests.rs:11077`), plus the 0.5.9 solo-detour tests in §12.1.
- `6587c8d` bumped Cargo.toml/Cargo.lock 0.5.8 → 0.5.9 and added the `CHANGELOG.md` `[0.5.9]` section describing both fixes (see `CHANGELOG.md` for the user-facing text).

---

## 7. Visible-item queries (`src/manga_spatial.rs`, `src/app/manga/spatial.rs`, `src/app/manga/visible_index.rs`)

> Which items are visible (and near-visible) is the input to every queue and cache decision. Small folders scan linearly, large ones query an `rstar::RTree`, and both return the identical sorted, deduplicated index list.

Small folders use a linear scan (`manga_collect_visible_indices_linear`). Larger ones use `rstar::RTree` through `src/manga_spatial.rs` (`SpatialRect { index, min, max }`, `query_indices`, `query_vertical_band`): overlap semantics match the linear path exactly, results are sorted and deduplicated, and strip mode uses a very wide synthetic X range because visibility is Y-only. Backend from config `manga_virtualization_backend` (`MangaVirtualizationBackend::{Auto, Linear, RTree}`, `src/config/types.rs:90-95`): `linear`, `rtree`, or `auto` (R-tree at `MANGA_VIRTUALIZATION_AUTO_RTREE_MIN_ITEMS = 2048`, `src/app/mod.rs:1963`). Code: `src/app/manga/spatial.rs` (`manga_visible_serve_order` at `:257`), `src/app/manga/visible_index.rs` (`manga_navigation_active_for_heavy_work`, `manga_settle_upgrade_wake`, `manga_note_navigation_state`); metrics `MangaVisibleQueryMs` and counters `MangaVisibleQueryRtree/Linear`.

**15 LOD buckets** are the other half of the visible-item vocabulary: `LOD_SIDE_BUCKETS` (`src/manga_loader/constants.rs:37-40`) = `[96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 2560, 3072, 4096, 5120, 6144]`. Every visible-item request (solo LOD, strip/masonry LOD, decode, thumbnail and stash/dialog sizing) rounds its target long side up to one of these 15 values, clamped to source size and `max_texture_side`; the loader tracks the highest side loaded per index so a repeat query within the same bucket is a no-op (§6.8).

---

## 8. Cache hierarchy (`src/metadata_cache/`, `src/folder_travel_cache.rs`, `src/app/cache_state.rs`)

> Every cache tier with its key and bound. Keys come from one spelling (`src/cache_key.rs`) so path + file identity + scope names the same entry in RAM, VRAM and redb. Do not confuse the 768 MiB decoded-image RAM cache with the 1024 MiB GPU texture budget or the 1 GiB on-disk metadata cache.

| Tier | Where | Key | Bound |
| --- | --- | --- | --- |
| Persistent metadata (redb) | `src/metadata_cache/` | path (`Bare`) | byte budget only (`metadata_cache_max_size_mb`, default 1024 MiB = `METADATA_CACHE_DEFAULT_MAX_SIZE_BYTES`), prune every 60 s |
| RAM mirror of that cache | `src/metadata_cache/cache.rs` | path | `DIMENSION_MIRROR_MAX_ENTRIES = 16_384` (`constants.rs:24`) |
| Solo decoded images (`moka`, sync) | `src/app/mod.rs:284,1418-1424`, `src/app/cache_state.rs` | `cache_key(path, TextureSide(side))` + `FileStamp` | **768 MiB** weighted (`DECODED_IMAGE_CACHE_MAX_BYTES`, `cache_state.rs:8`), entries > **256 MiB** skipped (`DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES`, `:12`); GIFs never cached |
| Solo textures (LRU) | `src/app/solo/textures.rs` | `cache_key` + side | `SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES = 8` (`mod.rs:1975`) + `SOLO_IMAGE_TEXTURE_CACHE_BUDGET_BYTES = 768 MiB` (`:1979`, enforced `media/swap.rs:199-203`) |
| Directory lists (LRU) | `src/media_index.rs` | directory | 64 directories; known-mtime revalidate 250 ms, unknown 2 s |
| Strip/Masonry textures | `src/manga_loader/texture_cache.rs` | index + path | byte budget = config `texture_cache_vram_limit_mb` (default **1024 MiB**, `config/defaults.rs:120`); 64–1024 entries are prefetch sizing hints only; pinned visible set + unpinned LRU |
| Manga decoded mailbox (RAM, UI side) | `src/app/manga/mailbox.rs` | index | `MANGA_DECODED_MAILBOX_MAX_ITEMS = 64` + `MANGA_DECODED_MAILBOX_MAX_BYTES = 512 MiB` (`mod.rs:1948,1952`; trimmed `mailbox.rs:276-280`) |
| Masonry folder metadata snapshots | `src/app/masonry/dim_cache.rs` | folder | RAM snapshot, `masonry_metadata_ram_cache_limit_mb` default **2048 MiB** (`config/defaults.rs:119`, converted `src/app/core_state.rs:18-22`) |
| Image-metadata summary cache | `src/image_metadata/cache.rs` | path + file identity + options mask | `SUMMARY_CACHE`, `METADATA_SUMMARY_CACHE_ENTRIES = 128` (`:14`) |
| Fullscreen view state | `src/app/fullscreen/view_state.rs` | path | RAM only, opt-out via `fullscreen_remember_view_state_in_ram` |
| Folder travel positions | `src/folder_travel_cache.rs` | `cache_key::TravelLayout` | 256-entry RAM mirror, 64 MiB file, write queue 256, schema v1 |

The three budgets that are easy to quote wrong: `DECODED_IMAGE_CACHE_MAX_BYTES = 768 MiB` with `DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES = 256 MiB` (solo decoded RAM, `src/app/cache_state.rs:8,12`, pinned by `src/app/tests.rs:10338`); `MIN_DECODE_ALLOWANCE_BYTES` is a separate floor (384 × 1024² B) of the decode RAM guard (`src/image_loader/memory_budget.rs:49`), not a cache limit; `MASONRY_CACHE_BUDGET_BYTES_IDLE = 768 MiB` / `_NAV = 512 MiB` (`src/manga_loader/budget.rs:41,43`) clamp prefetch sizing, not retention.

### 8.1 Persistent metadata cache (`src/metadata_cache/`)

- Backed by `redb` at `%LOCALAPPDATA%\rust-image-viewer\metadata_cache.redb` (`src/metadata_cache/backend.rs:24,31`), temp fallback. One table `media_dimensions` (`METADATA_TABLE`, `constants.rs`): dimensions + file-type code + animated flag + probe flags. **No thumbnails.** `SCHEMA_VERSION = 3` (`encode.rs:29`), `DIMENSION_RECORD_EPOCH = 2` (`encode.rs:23`).
- Each record names the epoch that wrote it (`DIMENSION_RECORD_EPOCH`); a record from before the epoch column decodes as epoch 0. A **video** dimension below the current epoch describes the coded frame rather than the displayed one (pre-PAR/rotation probes), so the lookup reports a miss and the file is re-probed; image dimensions were never affected and stay cached.
- Dimension records store the raw coded size plus orientation/crop and the `probe_flags` bits of the standards consulted (schema bumped in 0.5.5): a lookup only trusts a record whose flags satisfy its own `MetadataOptions` — a record probed with EXIF off cannot serve an EXIF-on lookup — and the display size is derived per options. Dimension probes use the `for_dimension_probe` subset, so ICC is never parsed just to size a tile.
- `SizeLimitedFileBackend` enforces `metadata_cache_max_size_mb` as a write gate, and the idle prune enforces the same budget by evicting the oldest-written records first (each record carries a `cached_at_secs` write age; rows migrated from older shapes have age 0 and go first). Defaults: budget 1024 MiB / `METADATA_CACHE_DEFAULT_MAX_SIZE_BYTES = 1 GiB` (`config/defaults.rs:118`, `constants.rs:41`), `PRUNE_INTERVAL_SECS = 60` (`:26`), writer queue cap 512 (`:28`), batch max 64 (`:30`).
- Older record shapes are **migrated in place on open**, not wiped: the pre-schema 5-field row and the schema-2 13-field row decode with zero stamp/age and are rewritten in the current shape. Only a pre-split database (legacy thumbnail tables) or redb corruption still rebuilds the file wholesale.
- Lookups hit the RAM mirror (`DIMENSION_MIRROR_MAX_ENTRIES = 16_384`) first and fall back to disk; dimension-record reads are deferred to the writer thread (`src/metadata_cache/writer.rs`), never performed on the UI path.
- Shutdown handshake: `request_metadata_cache_shutdown()` sets the flag, pokes the writer with the shutdown op and waits for `CACHE_WRITE_ACTIVE` to drain, so the fast-exit path never leaves the file mid-write. Tests can drive it through `test_hooks.rs`.

### 8.2 Cache-key identity (`src/cache_key.rs`)

One function, `key(path, KeyScope)` (`src/cache_key.rs:19-27`):

- `Bare` — byte-identical to redb keys (no suffix),
- `TextureSide(side)` — `#ts{side}` for RAM/GPU texture caches,
- `TravelLayout(layout)` — `#{layout}` for travel state.

Absolute paths are kept, relative ones canonicalized, Windows case folded, empty rejected. `file_identity` (`:14-18`) yields size + mtime for validation.

---

## 9. Image and animation architecture (`src/image_loader/`, `src/image_metadata/`)

> One loader for every still and animated format. Budgets are read from the header before pixels are allocated; decode fast paths are tried ahead of the general path and fall through on decline; animated formats share one streaming model and one control surface. `LoadedImage` (`src/image_loader/loaded.rs:35`) is the decoded payload every consumer (solo, strip, video-thumbnail path) shares.

### 9.1 Static path (`src/image_loader/`)

- `zune-image` handles `ZUNE_STATIC_EXTENSIONS = ["jpg","jpeg","png","bmp","psd"]` (`constants.rs:34`); the `webp` and `jpeg-xl` features were removed in `27c36b3` (the old webp feature dragged `jxl_oxide`/`zune-jpegxl` in through an unconditional upstream `use`). Static WebP dispatches to `webp_native.rs::decode_static_webp` (`libwebp-sys2`) first, then the `image` crate (`image-webp`) fallback (`decode_static.rs:283-307`). `image` handles ico/tiff and acts as the generic fallback (`image_decode.rs`); enabled features are `webp`, `ico`, `tiff` only.
- Direct decode fast paths: `zune-jpeg` and `zune-png` go straight to RGBA for common JPEG/PNG (`decode_static_jpeg_direct` `src/image_loader/zune.rs:157`, `decode_static_png_direct` `:199`, dispatch `:65-106`), reading through the mmap `MediaBytes` / `open_media_bytes` (`reader.rs:51-77`) with a buffered fallback. `LoadedImage::load_with_max_texture_side_and_options` takes a `prefetched_probe: Option<ProbedImage>` (`load.rs:66-75`, threaded to `decode_static.rs:64-70` and `load.rs:240+`) so a probe already done for sizing is not repeated. Unusual input falls back to the generic zune-image / existing decoders.
- Visual metadata application order (`decode_static.rs:213-262`, `apply_visual_metadata`): the XMP-crop branch does orientation → crop → downscale; the no-XMP-crop branch now does **downscale → orientation**; ICC/XMP tonal processing still follows the downscale. Display size is oriented; decode limits keep the stored frame size.
- Camera RAW (`wic_raw.rs`, `raw_preview.rs`; extensions in `constants.rs::RAW_IMAGE_EXTENSIONS`, 40 ext): recognized by extension and container header (TIFF-container RAWs need the extension to tell them from plain TIFF; signature-less containers such as old Minolta MRW/MDC, Kodak fixed-format `.raw`, and ARRI `.ari` fall back to the extension alone) and demosaiced full-size through system WIC codecs — never a bundled decoder — so coverage is per-machine: the Microsoft Raw Image Extension (or a vendor codec) must be installed for a format, and an undecodable file becomes a decode error, not dropped media. Grid/thumbnail requests prefer the maker's embedded JPEG preview (pure-Rust `zune-jpeg`, `raw_preview.rs`) or a WIC thumbnail/codec-scaled decode, and if WIC cannot open the container at all (e.g. Sigma X3F) that embedded preview alone still renders.
- `imagesize` header probing before any allocation (`probe.rs`).
- Decode budget from the header (`budget.rs`): the ceiling is the `max_decode_megapixels` setting (default **256 MP**, decimal megapixels, `config/defaults.rs:121`, published into an `AtomicU64` by `set_max_decode_megapixels`). The 8–1024 range in the registry table bounds the slider only: the number box and a preset file accept any larger value and it is honoured, with `ABSOLUTE_MAX_DECODED_PIXELS = 1,000,000 MP` (`budget.rs:54`) as the single backstop. `MIN_DECODE_ALLOC_BYTES = 256 MiB` (`budget.rs:65`) is the floor of the header-derived `max_alloc`, whose ceiling is the setting itself (`4 x ceiling + 128 MiB` of decoder scratch: `MAX_DECODED_RGBA_SCRATCH_BYTES = 128 MiB` `:58`, `DECODE_SCRATCH_ALLOWANCE_BYTES = 64 MiB` `:62`) rather than a fixed constant. The order of the two checks matters: the ceiling runs first, so a file that is simply too big reports the ceiling rather than a memory problem.
- `large_decode.rs`: decodes whose header declares more than `large_decode_threshold_megapixels` (default **16 MP**) take a permit (`parallel_large_decodes`, default 1, `MAX_PARALLEL_LARGE_DECODES = 2`) that yields to rayon (never parks, bounded wait) so a masonry sweep cannot hold several gigabyte-sized frames at once; a wait longer than `LARGE_DECODE_WAIT = 20 s` decodes anyway rather than failing the load (`large_decode.rs:52,80,83,86`). The threshold is one atomic both this gate and the memory guard read, so everything at or below it stays fully parallel.
- `memory_budget.rs`: one `GlobalMemoryStatusEx` before an oversized decode; a file above the threshold that needs more than `DECODE_AVAILABLE_RAM_SHARE = 0.5` of the available physical memory is refused with a message naming the setting instead of thrashing the pagefile. Files below the threshold are never refused, and an unknown memory reading disables the guard rather than guessing. `MIN_DECODE_ALLOWANCE_BYTES` (`:49`, 384 × 1024² B floor) is the guard's minimum allowance, not a cache limit.
- `fast_image_resize` for the hot resize (`src/image_resize.rs`), `image::imageops::resize` only when FIR rejects the buffer.
- Three decode fast paths ahead of the general one (`decode_static.rs`): an embedded **EXIF IFD1 thumbnail** when the requested side is ≤ `MAX_EXIF_THUMBNAIL_TARGET_SIDE = 512` (`exif.rs:22`; byte cap `MAX_EXIF_THUMBNAIL_BYTES = 512 KiB` `:18`; min long side 32 `:20`; `try_load_exif_thumbnail` called `decode_static.rs:167-186`), the C **`libwebp`** decoder which scales inside the decoder for static WebP (`webp_native.rs`), and an optional `libjpeg-turbo` path behind `--features turbojpeg` (`turbojpeg_decode.rs`, compile-gated `decode_static.rs:296-301`). Each falls through to the zune/`image` path when it declines, so a failed fast path costs a header read, not a failed load.
- Natural sort of directory entries (`sorting.rs`), `.lnk`-to-folder resolution (`shortcuts.rs`); rotation/flip/display helpers in `rotate.rs`, `rotation.rs`, `display.rs`, `screen_frame.rs`, `constructors.rs`.

### 9.2 GIF (`gif_decode.rs`)

`gif` + `gif-dispose` for frame decode and disposal. Frame counting/delays come from a block walk that skips pixel data instead of LZW-decoding every frame. GIFs under `GIF_FULL_DECODE_BUDGET_BYTES = 1 GiB` (`src/image_loader/constants.rs:61`, estimated decoded size) stream like WebP: first frame immediately, the rest from a background worker into the same all-frames-in-RAM store, so seeking is a plain frame swap. Past that budget, a sliding window (`GIF_FRAME_WINDOW_SIZE = 72`, `:54`) keeps RAM bounded, with the next window prefetched in the background during playback. A corrupt GIF is marked unloadable immediately instead of being retried in strip/masonry.

### 9.3 Animated WebP and APNG (`webp_stream.rs`, `webp_frames.rs`, `apng.rs`)

Animated WebP: decode the first frame for immediate display, then stream the rest over a bounded channel (`WEBP_STREAM_CHANNEL_CAPACITY = 96`, `constants.rs:48`) once the item is actually in use; detection is memoized per file stamp so dense browsing does not re-probe the same file. Animated PNG (`apng.rs`) follows the same two phases: a chunk walk (no decoding) finds `acTL` before the first `IDAT` for detection and the declared frame count for the stream-plan budget; zune-png iterates the frames (poster excluded via `is_part_of_seq`) and this crate composites each rect onto a full-canvas buffer with its own rect-local blend/dispose handling — zune's built-in post-processing clears the whole canvas on BACKGROUND disposal. Which formats stream is decided in one place (`anim_stream.rs`: `animation_stream_kind` + the streaming dispatcher), keyed on each format's budget.

### 9.4 Shared animation interface (`animation.rs`)

`set_frame`, `position_fraction`, `current_delay_ms`, `update_animation` etc. work for GIF, animated WebP and APNG alike, which is what lets one seekbar serve all of them (§12.6).

In strip/masonry the focused animation prepares on a worker thread (`manga_anim_preps`): scrolling never decodes on the UI thread, and the tile keeps its thumbnail until the prep lands, exactly as video tiles keep their placeholder. Losing focus parks the animation at its current frame (`manga_anim_resume_by_path`, keyed by path like video preview resume): the tile texture already shows that frame, decoded frames stay resident, and refocusing restarts the stream past them (`skip_frames`) and jumps back to the parked frame once resident. Entering Solo seeds the same frame as a pending resume applied when the stream reaches it; leaving Solo transfers the decoded frames to the manga entry (a one-frame stub stays in the Solo slot), so the placeholder resumes where Solo stopped. The park is written at every drop of the decoded frames — focus loss, the ±5-visible eviction, and the runtime-cache clear — so far jumps (Home/End) keep the position; the stream drain applies a pending resume the tick its frame lands and playback/upload hold still until then, like Solo's pending-resume hold. Animation prep has no navigation guard: mouse scrolling/hover spawns it instantly, and only a physically held keyboard scroll binding (`manga_keyboard_navigation_held`) delays it until release. `anim_hover_delay_ms` (default 0) additionally gates prep/stream start on focus stability: any focused-index change resets the timer, so every scroll source — wheel, scrollbar, PageUp/PageDown, Home/End, arrows, autoscroll, programmatic jumps — is covered without per-input tracking, and the tile shows the loading spinner during the wait. Videos share that trigger policy in `manga_update_video_focus` (instant spawn/seek/play on mouse focus; held-key hold deferring all three to the release frame via `manga_video_pending_play_after_paint`) while keeping the navigation-activity guard for heavy work (LOD, mipmaps, demand); their positions are recorded at the matching drop points (`clear_manga_video_players`, Solo-internal navigation).

### 9.5 Image metadata (`src/image_metadata/`)

One gated pipeline, driven by `MetadataOptions` (`types.rs:7`): EXIF on by default; IPTC, XMP, C2PA, ICC and MakerNotes opt-in, with the XMP orientation/adjustments sub-toggles counting only while XMP itself is on. Disabled standards are never extracted, let alone parsed.

- `extract.rs` pulls raw chunks out of JPEG, PNG, WebP, GIF, TIFF-based RAW and ISOBMFF containers; the per-standard parsers (`exif_parse`, `iptc`, `xmp`, `c2pa`, `icc`, `makernotes`) summarize them into `ImageMetadataSummary` (`types.rs:274`). RAW containers that hide their metadata (CR3, RAF, X3F, …) fall back to the installed WIC codec for only the enabled standards still missing (`merge_wic_raw_fallback`), opened once alongside the RAW probe. Parsing dependencies are `moxcms`, `quick-xml` (XMP), `jumbf` + `ciborium` (C2PA), `flate2`.
- `apply.rs` turns the summary (`EffectiveVisualMetadata`, `types.rs:256`) into display-ready pixels: orientation, XMP crop and tonal adjustments, and ICC-to-sRGB. Static decodes apply it in the order of §9.1 (no-XMP-crop: downscale then orientation; XMP crop: orientation → crop → downscale; ICC/XMP tonal after downscale); tiled, GIF and WebP decodes apply it before downscaling and report the oriented display size, while decode limits keep the stored frame size. The EXIF IFD1 thumbnail fast path compares oriented aspect ratios and is bypassed when the primary carries ICC, XMP override/adjustments or MakerNotes (§9.1).
- `cache.rs`: `SUMMARY_CACHE` LRU (`METADATA_SUMMARY_CACHE_ENTRIES = 128`, `:14`) keyed by path + file identity + options mask; `probe_metadata_cached` is the read path.
- The same summary feeds the detached **View Metadata** window (`src/app/dialogs/metadata.rs`, §12.3): one card per present standard, raw vs display dimensions, active transforms, and a copyable plain-text report. Probes are cached per option mask, so a Settings toggle refreshes it live and repeat frames are RAM lookups.
- Toggling any `metadata_*` setting invalidates the metadata, texture and layout caches and reloads the active views (`src/app/metadata.rs:31`); dimension lookups answer any enabled subset from the stored raw size plus probe flags (§8.1), so flipping EXIF off never needs a re-probe of untouched files.

---

## 10. Video architecture (`src/video_player/`, `src/video_thumbnail.rs`, `src/app/video/`)

> Video is one GStreamer pipeline per live player (crate `gstreamer` 0.23 against the bundled GStreamer 1.28.9 MSVC runtime), driven from the UI thread through bounded commands and a shared frame state, with zero-copy D3D surfaces imported straight into `wgpu`. Thumbnails are cheaper, separate pipelines behind a probe gate; playback picks decoders by rank, demotes silent or failing ones, and never blocks the UI thread on a GStreamer call.

### 10.1 Pipeline (`src/video_player/player_init.rs`, `create.rs`)

`playbin3` with `playbin` fallback, `gst::glib::filename_to_uri` for the URI (`player_init.rs:546`), plus an audio bin with volume and `autoaudiosink`. On Windows with the `wgpu` DX12 backend, full-resolution playback prefers `d3d12upload → d3d12convert → appsink` (`video/x-raw(memory:D3D12Memory),format=BGRA`) or `d3d11upload → d3d11convert → appsink` (`video/x-raw(memory:D3D11Memory),format=BGRA`) with automatic fallback to `NV12` / `RGBA` caps (`videoconvert → appsink`) when zero-copy links fail or hardware decoding is disabled. Borrowed NT handles are extracted and synchronized in `d3d12.rs` / `d3d11.rs`, imported into `wgpu` via `OpenSharedHandle` (`src/wgpu_shaders/d3d_video.rs`), while `NV12` frames render via the WGSL conversion path (`src/wgpu_shaders/nv12_video.rs`) and CPU consumers/fixed-dimension thumbnails use `RGBA`.

The `deinterlace` element playbin inserts into its video bin is configured from `element-setup` (`configure_deinterlace_element`, `player_init.rs`) for both `playbin` and the `playbin3` fallback: `mode=auto` keeps progressive streams bit-exact and skips interlaced caps the element cannot handle, `method=yadif` matches ffmpeg's `yadif=0:-1:0`, and `fields=top` keeps 1:1 output cadence instead of doubling frames.

Before any of that runs, `player_init` calls `container_guard::reject_pathological_container` (`src/video_player/container_guard.rs`). `qtdemux` walks nested ISO-BMFF boxes recursively on its streaming thread, so a file whose boxes nest a few thousand levels deep overflows that stack and takes the process down with `STATUS_STACK_OVERFLOW` — not catchable by a panic hook or a bus error. The guard is an iterative walk bounded by `MAX_CONTAINER_DEPTH = 64` and `MAX_CONTAINER_BOXES = 200_000`; it only walks files whose first box is a known QuickTime/MP4 type, so Matroska, AVI and Ogg pay one 8-byte read. `reject_pathological_container` guards the dimension probe and the thumbnail path as well as playback.

### 10.2 Decoder discovery and rank policy (`env.rs`, `decoders.rs`, `demotions.rs`, `candidates.rs`)

- Infer the GStreamer prefix from the loaded DLL, search `PATH` and common installs, prepend `bin`/plugin dirs, set `GST_PLUGIN_SCANNER`, and point `GST_REGISTRY` at a writable per-user path.
- Ranks via `GST_PLUGIN_FEATURE_RANK`: D3D12 first, D3D11 next, the D3D12 AV1 decoder deliberately below D3D11 AV1 (it has hung pipelines on some NVIDIA drivers). Ranks are applied before any `gst::init` and re-applied on live features afterwards, because probe workers may initialize GStreamer first.
- The same string keeps the software `avdec_*` decoders at `MARGINAL` (64) instead of `NONE`: hardware (1024/512) still wins every autoplug, but a `force-sw-decoders` pipeline — every first-frame extraction — can still pick `avdec_h265` instead of walking away from the file. That is what returns a real thumbnail for HEVC/H.265 before the chain falls back to the shell.
- MPEG-2 is the one codec whose hardware decoders are deliberately outranked: `avdec_mpeg2video` is ranked 2048 in every mode (even `disable_hardware_decode`), because the DXVA/NVDEC MPEG-2 decoders output blocky combing on interlaced DVD video and strip the `INTERLACED|TFF` buffer flags `deinterlace` needs. The hardware decoders keep lower positive ranks, so one still takes over when the software decoder is not installed.
- Hardware tiers demote under pressure — `d3d12 → d3d11 → software` — for the rest of the session, with a 60 s cooldown before a demoted factory can be reinstated.

Every blocking GStreamer call (`set_state`, seek, query) goes through `gst_threads.rs::run_gst_with_timeout` with a hard timeout, so a wedged decoder cannot freeze the UI thread: the load fails with "Timed out", the tier is demoted and playback retries one level down. The player also watches itself — no frame for ~3 s after a 3 s grace (excluding buffering, EOS and in-progress seeks) demotes the AV1 hardware decoders immediately — so the next AV1 file never pays the timeout. `bus_errors.rs`, `caps.rs`, `format.rs`, `labels.rs`, `properties.rs`, `control.rs`, `player.rs`, `player_transport.rs`, `player_tracks.rs`, `player_volume.rs`, `types.rs`, `state.rs`, `player_frames.rs`, `player_seek.rs`, `tests.rs` (88 tests) round out the module.

### 10.3 Alpha video (`alpha.rs`)

VP8/VP9 WebM with alpha needs `vp8alphadecodebin` / `vp9alphadecodebin` and `alphacombine`. When that path errors before preroll, the file is retried with the alpha decodebin ranked `NONE` and remembered in a 64-entry memo (`alpha_opaque_memoized`). `--probe-video` prints the ranks, the autoplugged path and the recorded reason. Config key `video_alpha_opaque_fallback` (live-apply, default on).

### 10.4 First-frame extraction (`src/video_thumbnail.rs`, `src/app/video/first_frame.rs`)

Two paths: a lightweight dimension probe (`src/video_thumbnail.rs`: deadline 1500 ms at `:185`, `set_state(Paused)` 8 s timeout at `:172`, null-state 1 s at `:178,202`; Windows shell metadata without GStreamer) and a first-frame pipeline (`extract_video_first_frame_thumbnail`, `src/app/video/first_frame.rs:50`): `set_state(Paused)` timeout **8 s** (`:725`), null set_state **1 s** (`:733,824`), initial wait **1500 ms** (`:782`), seek-to-zero timeout **2 s** (`:793`) followed by a **3000 ms** post-seek wait (`:806`), and after an initial timeout a **2500 ms** fallback wait (`:818`). If the seek to zero fails it falls back to the pre-seek preroll frame. *Every* video tile's first frame goes through the alpha-aware extractor, which is why a WebM with an alpha track also produces a thumbnail. Both pipelines set `uridecodebin::force-sw-decoders`, so per-tile work stays on software decoders: a hardware decoder per probed file leaves decoder devices and shared-texture handles behind, which is how a folder sweep exhausted GPU memory. Playback still uses the ranked hardware decoders.

Source order inside `extract_video_first_frame_thumbnail`: if the GStreamer runtime is unavailable, the OS shell thumbnailer alone (`:56-78`); otherwise software GStreamer (`:110-130`, trace `"gst_sw"`), then an optional alpha-opaque software retry (`:131-152`, `"gst_sw_alpha_retry"`), then the OS shell thumbnailer (`:159-176`, `"win_shell"`), then hardware GStreamer as the last resort (`:178-190`, `"gst_hw"` / `"failed"`). The shell is what answers for a codec no installed software decoder handles (HEVC/H.265 on a plain Windows install) at the cost of no decoder device. `extract_first_frame_attempt()` aborts the moment the bus reports `Error` or `AsyncDone`/`Eos` with no prerolled frame, instead of sleeping out the preroll while it holds a `VIDEO_PROBE_GATE` permit. A thumbnail returned below `requested_side` is recorded as full resolution, so it does not re-queue forever as a pending quality upgrade.

Playback's silent-decoder grace (`src/video_player/create.rs`): `HARDWARE_FIRST_FRAME_TIMEOUT = 600 ms` (`:29`), `SOFTWARE_FIRST_FRAME_TIMEOUT = 1500 ms` (`:30`), chosen at `:215-217`; `SILENT_DECODER_MEMO_TTL = 600 s` (`:102`), `SILENT_DECODERS` static (`:127`), `MAX_DECODER_ATTEMPTS = 8` (`:125`), `HARDWARE_DECODE_MAX_SIDE = 4096` (`:111`).

A video has two sizes: its **coded** size and the size it should be displayed at. Coded `1080x1080` with a `9:16` pixel aspect ratio is a `1080x1920` portrait clip, and a phone clip carries its rotation in the container, not in the frame. Every path that learns a video's dimensions — `probe_video_dimensions_with_gstreamer`, the Windows shell metadata (`System.Video.HorizontalAspectRatio`/`VerticalAspectRatio`/`Orientation`), the first-frame extractor, and `VideoPlayer` (`process_video_sample`, `VideoFrame::display_dimensions`) — applies PAR and rotation, so masonry slots, thumbnail bitmaps and live playback agree. `draw_manga_item()` also fits a texture whose aspect ratio diverges from a transient slot rect rather than stretching it.

Colour is the other half of that parity. The first-frame pipeline downscales **before** `videoconvert` (a 4K frame is converted once, at thumbnail size), applies `videoflip` from the container rotation before the frame is measured, and converts NV12 with the exact BT.601/BT.709/BT.2020 matrix in `first_frame.rs` — the coefficients the `nv12_video` shader and `d3d12convert` use — instead of GStreamer's CPU `videoconvert`, which reads an untagged HD stream as BT.601 and darkens it. The HD heuristic is read from the pre-scale dimensions so downscaling to the tile's side cannot demote a 1080p clip, limited-range (16-235) expansion matches the player's, and the RGBA caps no longer force `colorimetry=sRGB`, which had added a BT.709→sRGB transfer curve on top. A thumbnail and the first played frame of the same clip now agree.

### 10.5 Frame queue and reuse (`state.rs`, `player_frames.rs`)

Frames land in a shared `VideoState` with an adaptive queue (4, max 6) and a 16-buffer pool; stale frames are dropped when a fresher one is available; limited-range (16-235) RGBA is detected heuristically and expanded in place (`limited_range.rs`, SIMD over 8 channels).

### 10.6 Seek, buffering, sizing (`player_seek.rs`, `properties.rs`)

Local files enable playbin buffering with bounded ring buffers (`LOCAL_FILE_BUFFER_DURATION_NS = 10 s`, `LOCAL_FILE_BUFFER_SIZE_BYTES = 50 MiB`, `LOCAL_FILE_RING_BUFFER_MAX_SIZE_BYTES = 100,663,296 B` — 96 × 1024² B, `state.rs:194-198`) so short disk stalls do not force a full prefetch. Solo playback passes output bounds so GStreamer scales toward the viewport instead of decoding full-size frames.

An accurate video seek is a PAUSED decode-through seek, not a plain flushing seek (`plan_control_seek` → `execute_decode_through_seek`, `player_seek.rs` / `gst_threads.rs`): pause, arm the downstream `SeekDecodeGate` on the sink-bin ghost pads, flush-seek to the preceding keyframe (or let the demuxer snap when the container has no index), drop pre-target video/audio buffers, rewrite the first segment so the target starts immediately, prime the target frame from the preroll callback, and resume if playback was active. Audio-only files and pipelines without the gate keep the plain flushing seek, and a post-seek frame is primed so paused scrubs show the right image.

`pending_resume_after_seek` (`state.rs`) is the resume a decode-through seek owes playback: a track switch or plain seek that supersedes the seek restores `Playing` while it is set, while an explicit pause clears it and wins. A shared seek generation (`seek_generation`) is bumped whenever a seek-enqueuing command is queued (Seek, Restart, track switches, Drop), and every wait in the gated seek checks it, so an in-flight seek aborts immediately and a rapid drag burst coalesces onto its last target. Seeks that run synchronously on a caller thread go through `plan_sync_seek` and the same gate whenever the pipeline has video and the probe is attached.

Keyframe targets come from the container's own index when it has one. `load_seek_keyframes_ns` (`player_init.rs`) reads Matroska `Cues` (via a `SeekHead` hop, video-track cue times scaled to nanoseconds) or MP4 `stss` sync samples (presentation times mapped through track edits) once when the player is created, and `new_with_keyframes` lets a decoder-fallback retry reuse that parsed index instead of reading the file again. `preceding_keyframe_ns` picks the start point; keyframe drag previews seek the indexed keyframe directly (an open-GOP Matroska demuxer's `KEY_UNIT` snap could start mid-GOP on a delta frame), while containers without an index fall back to the demuxer's snap.

### 10.7 Focus policy in strip/masonry

Videos show thumbnails until focus is warranted; only one tile plays at a time. Masonry autoplays the hovered video tile, but only after a cheap safety gate clears it (`masonry_video_playback_block`, `src/app/manga/video_safety.rs`): a lost device, a tile whose player already failed in this window, or a texture cache over its VRAM budget blocks playback, and the tile paints an X card (`paint_tile_playback_blocked_glyph`) instead of a play glyph. A tile that failed to play shows the X alone; the two device/VRAM states also caption it. There is no size limit on what may play: the decoder that cannot handle a frame is demoted, not the file rejected. Hover previews also decode at the tile's on-screen size (`masonry_hover_video_output_bounds`) rather than the adapter maximum: a full-size output surface costs hundreds of megabytes per hovered video, which is what made sweeping a video-heavy folder exhaust GPU memory. Long Strip plays the focused video; visible previews keep a RAM-only resume map pruned by spatial visibility (`src/app/video/resume.rs`); a focused load resumes from the last preview position and keeps mute/volume when output bounds change. Long Strip keeps focused playback at source quality and does not restart on zoom.

A file that cannot be decoded at all has to be allowed to *stay* failed. The per-index attempt count lives in `backoff.rs` and both `request_visible_retry()` and the stall-heal `RetryRepair::ResetState` preserve it instead of zeroing it — a retry that forgets the failures it already paid for is an infinite loop for a corrupt file, since every frame that notices the blank tile asks again. Once `is_retry_settled(index, is_video)` reports the ceiling (`VIDEO_THUMBNAIL_REVIVE_MAX = 2`, §6.14) the tile is marked unloadable: it stops spinning, stops respawning a hover player, and paints the X. A tile the probe gate merely deferred is not settled and keeps its retries.

A decoder that accepts a stream but never fills the appsink is treated as a decoder failure during player construction (`src/video_player/create.rs`): when a playing pipeline delivers no frame within its first-frame grace period (600 ms hardware, 1500 ms software, §10.4), every decoder that pipeline autoplugged is demoted and the load retried. A hardware demotion forces the codec's software fallback ahead of the remaining hardware tier; a silent software decoder is demoted in favour of the next installed software decoder for its codec (`demote_silent_software_decoder`, `src/video_player/demotions.rs`). The chain therefore walks D3D12 → D3D11 → software, and openh264dec → avdec_h264 when even the first software decoder rejects the frame: a level-6 4096×6216 H.264 clip, which the D3D12 decoder reports no frames for and openh264dec cannot decode, plays through avdec_h264 instead of being refused.

The rank changes a load makes are undone as soon as its pipeline exists, newest first, because the ranks only steer decoder selection while a pipeline prerolls (`reinstate_demotions_since`). That keeps one silent file from moving every other file of the same codec onto software decoding for the cooldown. The decoders a path was found silent on are also remembered for ten minutes (`SILENT_DECODERS`, `SILENT_DECODER_MEMO_TTL = 600 s`), so re-opening that file skips straight to the decoder that works instead of paying each first-frame timeout again.

A stream larger than `HARDWARE_DECODE_MAX_SIDE` (4096) never reaches a hardware decoder at all (`demote_hardware_decoders_for_load`). `d3d12h264dec` accepts a 4096×6216 level-6 H.264 stream and then delivers nothing; the attempt itself faults the NVIDIA driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR`, 200 MiB of an 11 GiB budget in use, and `VK_ERROR_DEVICE_LOST` when wgpu draws through Vulkan). That removal is adapter-wide, so it takes the viewer's own device down — the "crash" was the driver, not the player, and a demotion after the fact cannot undo it. The gate runs before the first pipeline is built, is scoped to the load by `RestoreDecoderRanks`, and leaves every source at or below 4096 (4096×2160 included) on its hardware decoder.

Handoffs do not restart decoders. A Long Strip tile's live `VideoPlayer` is moved into Solo and moved back when Solo exits (`prepare_solo_video_handoff_from_strip` and `capture_solo_video_player_for_strip_entry` in `src/app/video/resume.rs:161,197`; `install_manga_video_player_for_path` at `:219`; callers `src/app/app_loop.rs:506` and `src/app/manga/hit_test.rs:100`), keeping position, mute, volume and play state. Masonry and Gallery cannot hand their pipeline over — its output bounds are the tile's — so the tile-scaled player stays up as **LQ** while a full-resolution **HQ** pipeline warms off screen and the two swap picture and audio in a single frame (`start_async_video_load_for_upgrade`, `poll_staged_solo_video_upgrade`, `src/app/media/solo_load.rs`). The UI never seeks HQ: it stores the live LQ playhead once a frame into `SoloVideoUpgradeSync` (`src/app/state.rs`), a lock-free block of atomics holding position, play state, a seek epoch and the cancel flag, and the worker reads it in `prepare_deferred_solo_video_upgrade` (`src/app/workers.rs`) to preroll HQ paused, muted and `SOLO_UPGRADE_INITIAL_LEAD_SECS = 0.75` s ahead — so a 4K pipeline that takes seconds to build still lands ahead of LQ. The staged player then advances one step per frame: `SoloUpgradePhase::WaitingForTrigger` starts HQ, still muted, once the remaining lead falls to `SOLO_UPGRADE_STARTUP_LEAD_SECS = 0.045` s, and `WarmingLive` swaps only after HQ has advanced its PTS or `samples_delivered`, sits within `SOLO_UPGRADE_MAX_DRIFT_SECS = 0.18` s of LQ and is not buffering; the warmed GPU surface moves onto the solo key with a re-upload fallback and `rescale_zoom_for_video_dimension_upgrade` keeps the framing. A paused LQ swaps on a frame within `SOLO_UPGRADE_PAUSED_MATCH_SECS = 0.08` s instead of starting playback, a lead that would run past the end parks at the loop start and waits for LQ to wrap there, and a user seek bumps the epoch so HQ is re-prepared on the worker rather than seeked on the UI thread.

Staying on LQ is the approved outcome, so an upgrade that nothing can install is discarded rather than swapped in paused: leaving Solo, navigating away, a wedged or errored HQ, no live frame within `SOLO_UPGRADE_LIVE_START_TIMEOUT = 3.5` s, end of stream on a non-looping video, or `SOLO_UPGRADE_MAX_RESEEKS = 3` re-dispatches all throw the staged player away. A seek-time `BUFFERING` message cannot pause a pipeline that just went live (`suppress_buffering_pause_for`). `RIV_DIAG` traces the handoff as `solo-upgrade-staged`, `solo-upgrade-play`, `solo-upgrade-swap` and `solo-upgrade-worker`. A grid → Long Strip switch evicts tile-scaled players so the strip rebuilds them at source size while their frames stay visible. (`SoloUpgrade` is also a `VideoSurfaceKey` variant — §11.2 — not a mode.)

A focused tile load prerolls **paused**. Its first frame is pulled and uploaded while the player is still paused, and `play_async()` is deferred to the next frame (`manga_video_pending_play_after_paint`) so GStreamer's live clock cannot advance past the opening frames during the GPU upload and the vsync wait — otherwise a hovered clip appeared to start a few frames in, and the play glyph was painted over a video that was already starting. Masonry and Gallery also repaint every 7 ms like Long Strip, rather than 16 ms.

A retry only counts as progress when it retires a decoder this load has not already tried. Two software decoders are the case that does not: demoting `openh264dec` forces `avdec_h264` ahead of it, and demoting `avdec_h264` forces `openh264dec` back, so the pair re-ranks each other forever while every round rebuilds the pipeline. `MAX_DECODER_ATTEMPTS = 8` caps the loop as well; without both, a file that no installed decoder can play never finishes its load.

### 10.8 Native-resolution video is bounded per side

The zero-copy path asks the decoder for a surface at the source size and lets the shader scale it. `d3d12upload`/`d3d12convert` accept a 4096×6216 H.264 stream and then deliver no sample at all, which turns into a silent preview and a full retry chain; the same file decodes at 2698×4096 through the CPU convert/scale path (measured with `--probe-gpu-play`). Solo, long-strip and stash previews therefore cap their native-resolution bound at `MAX_VIDEO_GPU_SIDE` (4096, `src/app/decode.rs:88`): anything that fits keeps zero-copy at native resolution, anything larger is scaled down for the GPU. The same bound is what keeps a 25 MP frame from becoming a 101 MiB texture per buffer.

Tile previews reach zero-copy too. `d3d12convert` / `d3d11convert` produce a `BGRA` D3D surface at the tile's scaled size (`select_zero_copy_backend` no longer refuses an `output_dimensions` pipeline), so a hovered preview is scaled on the GPU instead of downloaded and re-uploaded; the system-memory caps stay as the fallback branch. The appsink runs with `qos(false)` — adaptive QoS let a preview drop frames behind a clock that was already skimming.

A cached D3D shared handle pins the decoder-pool buffer it was opened from, so the handle cache also evicts by bytes (`MAX_CACHED_HANDLE_BYTES = 192 MiB` per surface) on top of its count ceiling.

A lost wgpu device is reported rather than silently fatal (`src/app/device_loss.rs`): the device-lost callback and the out-of-memory uncaptured error write `device-loss.log` beside `panic.log`, and the frame loop leaves before the next frame uploads through the dead device (which otherwise panics inside egui-wgpu's staging-buffer path under `panic = "abort"`). The line carries DXGI's own verdict (`ID3D12Device::GetDeviceRemovedReason`: a TDR, a driver fault, or a refused allocation) and the local/non-local VRAM budget at that instant, which is what separates memory pressure from a hung command.

### 10.9 GPU probes (`--probe-gpu`, `--probe-gpu-play`)

The viewer draws through DX12 on Windows: the instance descriptor requests `Backends::DX12` (§3.3), so `request_adapter` never has a Vulkan adapter to walk to first. Every video path here is DX12 code — the zero-copy D3D12 interop, the DXGI memory/removal diagnostics — while GStreamer decodes through D3D12 regardless; Vulkan is reachable only through an explicit `WGPU_BACKEND`. The chosen adapter, backend and DX12-ness are logged once as `[gpu]` at startup.

Both probes hold a DX12 wgpu device open with no window and no input. `--probe-gpu <path|folder>` runs the tile path per file — shell video dimensions, GStreamer dimension probe, first-frame thumbnail, mipmapped texture — and reports the step after which the device was lost (`RIV_GPU_PROBE_THREADS=n` runs them concurrently, like the decode workers). `--probe-gpu-play` runs the real zero-copy playback path and reports frames delivered, frames imported, and VRAM; `RIV_GPU_PROBE_OUTPUT_SIDE=native` removes the bound above to reproduce the no-frames case.

### 10.10 Subtitle overlays and exact ASS rendering (`subtitles.rs`, `container_subtitles.rs`, `ass_renderer.rs`)

Text subtitles never go through `playbin`: an external sidecar is parsed in-process, and the embedded text tracks of a local MKV/WebM/MP4/M4V/MOV are extracted sparsely on a background thread (`container_subtitles.rs`, extension list at `:29`, walking the container structure and seeking over every payload that is not a subtitle block, progressively so the first minutes of a movie are usable while the rest is still read — `:12`). Both become in-memory cue lists on the same `stream_time` clock as the uploaded video frame. Switching tracks or sidecars is a swap of parsed cues, no pipeline write and no flush seek. The egui overlay in `src/app/video/subtitle_overlay.rs` draws them. Appearance is customizable in Settings → Video → Subtitles with a live preview (font, size, colours, opacity, bold/italic/underline, shadow/outline edge, background pill, margin), and track/sidecar switches are applied on the control thread as cue-list swaps, never as pipeline writes on the UI thread.

ASS/SSA can additionally be rendered *exactly* (styles, positioning, karaoke) by libass through GStreamer's `assrender`, behind the **Exact .ASS rendering** toggle (`subtitle_exact_ass`, on by default). This is a standalone micro-pipeline in `ass_renderer.rs`, driven from the UI thread, and the main playback pipeline is untouched: `PLAY_FLAG_TEXT` stays off, so zero-copy D3D12 output, clock sync and 0 ms switching keep working. A transparent RGBA `appsrc` feeds `assrender`, whose `text_sink` receives the script header as `codec_data` on the caps and one buffer per event, and an `appsink` returns the composited frame. The canvas is the video size capped at 1920 px on the longer edge; embedded MKV font attachments are injected as `GST_TAG_ATTACHMENT` samples; a marker buffer queued behind the events (seen and dropped by a pad probe on `text_sink`) makes the two-`appsrc` handoff race-free. Nothing is rendered when no event covers the requested time, a repeated time is served from the frame cache, and a backward seek rebuilds the micro-pipeline. Every failure (plugin missing, bad header, timeout) is recorded and falls back to the egui overlay, never to a stalled video.

Matroska attachments are often at the end of the file: the EBML scanner reads `SeekHead` first, and if it references `Attachments` it seeks there before walking the clusters, so the fonts of the first ASS cue at `t = 0` are already registered.

---

## 11. Rendering and GPU shaders (`src/wgpu_shaders/`, `src/texture_upload.rs`)

> The renderer is `wgpu` 30 through `egui-wgpu`; **five** `.wgsl` modules back **five** render pipelines registered in the `callback_resources` of the egui renderer and drawn through `egui_wgpu::PaintCallback` on top of the normal egui pass. They exist because the UI painter cannot do the job alone: it has one sampler state per texture, it copies every frame up as RGBA, and it cannot rotate or filter an image with a windowed kernel. All shader files live in `src/wgpu_shaders/`.

| `.wgsl` module (lines) | Entry points | Uniforms / bindings | Pipeline + labels (`src/wgpu_shaders/*.rs`) |
| --- | --- | --- | --- |
| `src/wgpu_shaders/scaling_fast.wgsl` (168) | `@vertex vs_main` (`:41`), `@fragment fs_main_gamma` (`:160`), `@fragment fs_main_linear` (`:165`) | `ScalingUniforms` (`:16`), uniform binding 0, texture+sampler bindings 0/1 (`:31-33`); consts `FILTER_CATMULL_ROM=0`, `FILTER_EXACT_1TO1=3`, `FILTER_NEAREST=4` (`:12-14`) | `SCALING_FAST_WGSL` include `scaling.rs:15`; labels `riv_scaling_shader_fast` / `riv_scaling_pipeline_fast` (`scaling.rs:417-418`). Handles 1:1, nearest, Catmull-Rom, and trilinear mip fetch (`evaluate_color`, `:130-155`) |
| `src/wgpu_shaders/scaling_lanczos3.wgsl` (198) | `vs_main` (`:39`), `fs_main_gamma` (`:190`), `fs_main_linear` (`:195`) | same `ScalingUniforms`/bindings (`:14-31`) | `SCALING_LANCZOS3_WGSL` at `scaling.rs:17`; labels `riv_scaling_shader_lanczos3` / `riv_scaling_pipeline_lanczos3` (`scaling.rs:88-89`). Adaptive Lanczos3 downscale only |
| `src/wgpu_shaders/scaling_lanczos2.wgsl` (161) | `vs_main` (`:36`), `fs_main_gamma` (`:153`), `fs_main_linear` (`:158`) | same (`:11-28`) | `SCALING_LANCZOS2_WGSL` at `scaling.rs:19`; labels `riv_scaling_shader_lanczos2` / `riv_scaling_pipeline_lanczos2` (`scaling.rs:93-94`). Constant-cost 8×8 Lanczos2 super-sampling for unmipmapped >4× minify |
| `src/wgpu_shaders/nv12_video.wgsl` (169) | `vs_main` (`:43`), `fs_main_gamma` (`:160`), `fs_main_linear` (`:166`) | `Nv12Uniforms` (`:17`), Y texture / UV texture / sampler group-1 bindings 0/1/2 (`:32-35`); matrix BT601=0 / BT709=1 / BT2020=2 (`:7-9`), limited/full (`:11-12`), filter (`:14-15`) | `NV12_VIDEO_WGSL` at `nv12_video.rs:16`; shader `riv_nv12_video_shader` (`:135`), BGLs `riv_nv12_uniform_bgl` (`:141`) / `riv_nv12_texture_bgl` (`:156`), layout `riv_nv12_pipeline_layout` (`:188`), pipeline `riv_nv12_video_pipeline` (`:216`); entries `vs_main` + `fs_main_linear` for an sRGB target else `fs_main_gamma` (`:196-200,220,241`) |
| `src/wgpu_shaders/d3d_video.wgsl` (112) | `vs_main` (`:35`), `fs_main_gamma` (`:103`), `fs_main_linear` (`:109`) | `D3dVideoUniforms` (`:10`), pics bindings (`:25-27`), filter consts (`:7-8`) | `D3D_VIDEO_WGSL` at `d3d_video.rs:18`; shader `riv_d3d_video_shader` (`:202`), BGLs `riv_d3d_video_uniform_bgl` (`:208`) / `riv_d3d_video_texture_bgl` (`:223`), layout `riv_d3d_video_pipeline_layout` (`:245`), pipeline `riv_d3d_video_pipeline` (`:273`); entries `vs_main` + `fs_main_linear` if sRGB else `fs_main_gamma` (`:253-256,277,298`) |

`dd61246` split the former single scaling shader into three tiers (R055 renamed the old module to `scaling_lanczos3.wgsl`; `scaling_fast.wgsl` and `scaling_lanczos2.wgsl` were added) so the common cases reach a cheap pipeline and only real Lanczos work loads a heavy module. `scaling.rs` holds 11 tests (1 ignored).

### 11.1 Image scaling (`scaling.rs`, `scaling_fast.wgsl`, `scaling_lanczos3.wgsl`, `scaling_lanczos2.wgsl`)

`paint_scaled_image` (`scaling.rs:1118`) replaces the "draw a texture into a rect" call for stills and thumbnails.

- `ScalingFilterMode` (`scaling.rs:29-40`): `CatmullRom = 0`, `Lanczos3 = 1`, `ExtremeMinify = 2`, `Exact1To1 = 3`, `Nearest = 4`.
- `ScalingPipelineTier` (`:57-98`): `Fast = 0`, `Lanczos3 = 1`, `Lanczos2 = 2`. `for_mode` (`:67-76`): `Lanczos3 → Lanczos3`; `ExtremeMinify if !has_mipmaps → Lanczos2`; everything else (`ExtremeMinify` with mipmaps, `CatmullRom`, `Exact1To1`, `Nearest`) → `Fast`. `wgsl()` (`:83-96`) maps `Fast → None` (uses `SCALING_FAST_WGSL`) and `Lanczos3`/`Lanczos2` to their heavy module/labels.
- `select_scaling_filter_mode` (`:181-227`) picks `ScalingFilterMode` in this exact order: (1) `Nearest` if the user `TextureFilter::Nearest`; (2) `Exact1To1` if tex dims are 0 or dst dims <= 0, or |src−dst| <= 0.5 px on both axes (after rotation swap); (3) `CatmullRom` if `minify_ratio <= 1.0` (magnification); (4) `ExtremeMinify` if `has_mipmaps && minify_ratio >= MIP_TRILINEAR_MIN_RATIO` (`MIP_TRILINEAR_MIN_RATIO = 1.0 / 0.90`, `:177`); (5) `CatmullRom` if `!has_mipmaps && dst_w * dst_h > LANCZOS3_MAX_DST_PIXELS && minify_ratio <= 4.0` (`LANCZOS3_MAX_DST_PIXELS = 1_500_000.0`, `:174`); (6) `Lanczos3` if `minify_ratio <= 4.0`; (7) else `ExtremeMinify` (mipmapped trilinear, or Lanczos2 when `!has_mipmaps`).
- Constants: `UNIFORM_SIZE_BYTES = 64`, `INITIAL_UNIFORM_BUFFER_SLOTS = 64`, `DEFAULT_BIND_GROUP_CACHE_CAP = 128`, `BIND_GROUP_STALE_PASS_THRESHOLD = 16` (`scaling.rs:21-24`).
- The uniform carries the **sub-UV crop** (`compute_clipped_sub_uv`, shared with the video shaders): the visible part of a zoomed/panned image is a UV rect, so a partially off-screen image never uploads or samples anything outside its own rect. Rotation and flipping happen inside `apply_rotation_and_flip` in the shader, so a rotated image is one draw call instead of a pre-rotation pass. Uniform slots are pooled in a persistent buffer and bind groups cached in an `LruCache` with a stale-pass epoch, so drawing thousands of tiles allocates neither a buffer nor a bind group per tile per frame.
- Labels: `riv_scaling_uniform_bgl` (`:336`), `riv_scaling_texture_bgl` (`:351`), `riv_scaling_pipeline_layout` (`:373`), `riv_scaling_linear_sampler` (`:422`), `riv_scaling_uniform_buffer` (`:587`), `riv_scaling_uniform_bind_group` (`:593`), `riv_scaling_texture_bind_group` (`:633`).
- **Warm-up**: `register_scaling_resources` (`:734`), `start_fast_scaling_warmup` (`:830`) spawns thread `"scaling-fast-warmup"` (`:865`), `spawn_heavy_scaling_warmup` (`:895`) spawns `"scaling-heavy-warmup"` (`:910`); readiness checks `fast_scaling_ready` (`:936`) and `heavy_scaling_ready` (`:942`); `ScalingPaintCallback::prepare` (`:991-1045`) adopts the warm-up result or builds synchronously. Started from `src/app/decode.rs:260-285` with `predicted_startup_scaling_tier` (`src/app/startup_prewarm.rs:278`); the startup reveal waits on readiness in `src/app/ui/zoom.rs:91-160` (exact 1:1 skips the fast wait; heavy waits heavy; 2 s budget).

### 11.2 Video surfaces (`nv12_video.rs`, `d3d_video.rs`, `mod.rs`)

`VideoSurfaceKey` (`src/wgpu_shaders/mod.rs:14-21`) has **5 variants**: `Solo`, `SoloUpgrade`, `Manga(usize)`, `Stash`, `Transition`; each key has a persistent surface. `GpuVideoSurfaceKind::{Nv12, D3d}` (`:25-28`) is what the draw path asks for to pick the right painter, and `upload_gpu_video_frame` (`:38-72`) keeps them mutually exclusive: importing a D3D surface removes the NV12 one for that key and vice versa, and RGBA frames remove both. `register_video_shader_resources` (`mod.rs:31-34`) calls `register_nv12_video_resources` (`nv12_video.rs:444`) and `register_d3d_video_resources` (`d3d_video.rs:527`); each video pipeline also lazily inserts in its `prepare` (`nv12_video.rs:620-621`, `d3d_video.rs:740-741`).

- **NV12** (`nv12_video.rs`): the planar `R8Unorm` Y and `Rg8Unorm` UV planes are uploaded as they arrive and converted in the shader, with colorimetry (`VideoColorMatrix`) and range (`VideoColorRange`) passed in the uniform so BT.601/709/2020 and full/limited range are one code path.
- **D3D zero-copy** (`d3d_video.rs`): a GStreamer `D3D12Memory`/`D3D11Memory` sample carries a borrowed NT handle. The shader path imports it with `OpenSharedHandle` into a `wgpu` texture and samples it directly, so a 4K frame is never copied to system memory nor re-uploaded. Imported handles are cached per surface (`MAX_CACHED_HANDLES_PER_SURFACE = 16`, `:22`) and, because a cached handle pins the decoder-pool buffer it was opened from, by bytes as well (`MAX_CACHED_HANDLE_BYTES = 192 * 1024 * 1024`, `:30`): sixteen handles are nothing at 1080p and 580 MiB at 4K. `INFLIGHT_SAMPLE_RING_LEN = 3` (`:31`) keeps a few samples alive so a texture is not released while the GPU may still be reading it.

---

## 12. UI, modes and settings (`src/viewer_mode.rs`, `src/app/`, `src/settings_registry/`, `src/config/`)

> `viewer_mode.rs` decides which mode and layout the app is in; `src/app/` performs the effects; `settings_registry/` declares every editable setting once and renders a preset INI; `config/` holds the persisted `Config` struct and the legacy alias table. Mode, layout, fullscreen and settings terms are overloaded — read `GLOSSARY.md` before naming anything new here.

### 12.1 Mode state machine (`src/viewer_mode.rs`)

- `Mode::{FloatingSolo(MangaLayoutMode), FullscreenSolo(MangaLayoutMode), Strip(MangaLayoutMode)}` (`:41-44`). `is_manga()` / `is_strip()` = `Mode::Strip(_)` (`:77-83`); `is_fullscreen()` = not `FloatingSolo` (`:85-87`, includes Strip and FullscreenSolo); `is_solo()` = not `Strip` (`:89-91`); `is_solo_fullscreen()` = `FullscreenSolo` (`:93-95`).
- `MangaLayoutMode::{LongStrip, Masonry, Gallery}` (`:8-12`) is sticky: it survives solo excursions and decides what the next strip entry restores. `is_grid()` is true for `Masonry | Gallery` (`:15-16`), so `is_masonry()` = `is_manga() && is_grid()` **includes Gallery** (`:101-104`); `is_true_masonry()` excludes it (`:106-108`); `is_gallery()` (`:110-112`); `shows_preview_video_controls()` is true only for LongStrip (`:19-21`); `travel_layout()` maps both grid layouts to `FolderTravelLayoutMode::Masonry` and LongStrip to `LongStrip` (`:23-29`).
- Transitions go through `ModeState::transition(ModeEvent)` (`ModeState` `:146`, `ModeEvent` `:171+`), which validates them.
- **0.5.9 strip-return / titlebar latches** (`b594648`): `TitlebarToggleReturnMode::{Fullscreen, Manga(MangaLayoutMode)}` (`:33-37`); `StripReturn { layout, button_only }` (`:139-143`); `strip_return_layout()` (`:269-271`), `set_strip_return_layout()` (`:273-278`), `clear_strip_return()` (`:280-282`); `return_mode_for_fullscreen_toggle()` (`:284-289`) returns the strip layout only for a non-button-only `StripReturn`; `current_titlebar_return_mode()` (`:291-303`) returns `Fullscreen` for any non-manga mode even if a strip-return layout is latched, `Manga(layout)` only in Strip; `preserves_strip_return_on_fullscreen_toggle(&self, entering_fullscreen, toggled_from_titlebar)` (`src/app/window/fullscreen.rs:141-150`) is true only when leaving fullscreen via the titlebar from solo fullscreen with a latched `strip_return_layout`. Result: the titlebar restore exits to floating while remembering solo fullscreen, maximizing re-enters `FullscreenSolo` instead of the strip, and strip return stays latched for the explicit right-click/layout-button return.
- Titlebar return latches (`titlebar_previous_mode`, `titlebar_pending_restore_layout`, `force_floating_layout_once`, `pending_fullscreen_layout`, `pending_maximized_layout`) live here too. `viewer_mode.rs` only decides; effects stay in `app/`. 44 tests including `titlebar_restore_and_reentry_from_solo_fullscreen_stays_solo_with_strip_return` (`viewer_mode.rs:619`); the app-side tests are `strip_return_preservation_applies_to_titlebar_exit_from_solo_fullscreen` (`src/app/tests.rs:10898`), `titlebar_exit_from_solo_fullscreen_round_trips_with_strip_return_intact` (`:10924`), `fullscreen_shortcut_preserves_strip_return_when_entering_from_floating` (`:11024`).
- Adjacent terms that are not `Mode`: `StartupWindowMode::{Floating, Fullscreen}` (`src/config/types.rs:97-102`, config `startup_window_mode`, default `Floating` `src/config/defaults.rs:109`) is the startup preference; `FullscreenMode::{Borderless, Windowed}` (`types.rs:104-112`, default `Borderless` `defaults.rs:28`) is how fullscreen covers the display (`Borderless` = `rcMonitor` including the taskbar, `Windowed` = `rcWork`; `fullscreen_target_uses_work_area` = `config.fullscreen_mode == FullscreenMode::Windowed`, `src/app/window/rects.rs:15-16`).

### 12.2 Texture uploads (`src/texture_upload.rs`)

`UploadKind` (`StaticImage`, `AnimatedFrame`, `VideoFrame`, `VideoThumbnail`, `MangaVideoThumbnail`, `StaticThumbnail`, `MangaPage`, `MangaAnimatedFrame`, `Placeholder(StaticImage|Video|AnimatedImage)`) → `KindRule { filter, gate, meaningful_minify, navigation_veto, frame_budget_veto }`. Mipmaps only when the texture beats its on-screen size by `MEANINGFUL_MINIFY_RATIO = 1.15` (`:11`), minified below the configured min side (`MIN_MIPMAP_SIDE_FLOOR = 1`, `:14`), and never for per-frame media; `UploadPolicy`/`wants_mipmap` at `:265-290` and `:482-500`; settings `manga_mipmap_static`, `manga_mipmap_video_thumbnails`, `manga_mipmap_min_side` (default 128 px) at `src/settings_registry/table.rs:971-1006`. `MAX_UPLOAD_RGBA_BYTES = 256 MiB` (`:18`) and `oversized_payload_reason` reject a payload before it can cost 2× in `color_image`.

The RGBA → `egui::ColorImage` conversion also lives here (`rgba_slice_to_color_image`, `rgba_vec_to_color_image`) and is what workers call, so the UI thread only ever hands an `Arc<ColorImage>` to `upload`; tiled strips take the same path per strip.

### 12.3 Settings (`src/settings_registry/`)

- `table.rs`: `SETTINGS` — **201 entries** including **84 shortcut entries**, each `Setting { id, key, tab, label, group, help, kind, applies, unused, action }`. This is the single declaration of every editable value; `id` equals the table index (a new entry renumbers the tail, so `api.rs` ids must move with it) and `group` is the card the row is drawn under (e.g. Performance holds `Hardware`, `Decode limits`, `Image scaling`, `Caches`, `Animation`; Appearance holds `Theme` and `Masonry`).
- **5 preset sections**: canonical `["Settings","Image","Video","Performance","Shortcuts"]` (`presets.rs:19`), rendered by `render_preset`, parsed by `parse_preset_detailed`, rewritten by `rewrite_preset` (`presets.rs:61,157,253`). `SettingsTab` (`types.rs`): `General, Appearance, ZoomScroll, Motion, Autoscroll, Window, Files, Image, Video, Performance, Shortcuts`.
- **4 restart keys** (`Applies::Restart`, `table.rs:447,459,483,572`): `startup_window_mode`, `single_instance`, `vsync`, `metadata_cache_max_size_mb`; every other row is `Applies::Live`.
- `SettingKind::Int { min, max, slider_only, hard_min }`: `slider_only` is the distinction that matters for the decode limits — the slider stops at the documented range, while the box beside it and a preset file accept anything above `hard_min`, so a `10000` MP preset really is a 10000 MP limit.
- Deprecated `gallery_*` shortcut keys are accepted as read/rewrite aliases for canonical `masonry_*` entries (`deprecated_gallery_alias` `presets.rs:22-45`: `gallery_pan`→`masonry_pan`, `gallery_goto_file`→`masonry_goto_file`, `gallery_freehand_autoscroll`, `gallery_mark_file`, `gallery_toggle_mark_file`, `gallery_pan_*`→`masonry_pan_*`; action-name parsing `src/config/actions.rs:203+` accepts `gallery_pan`, `gallery_goto_file`, `gallery_go_to_file`, …). They do **not** mean "the Gallery layout only".
- `types.rs`: `SettingsTab`, `SettingKind`, `RowControl`, `SettingValue`, `Applies`; `accessors.rs`: generic `value_of` / `set_bool` / `set_num_field` / `set_text` over `Config`; `guards.rs`; `text.rs`: value formatting, section names, cross-setting guards (e.g. autoscroll min ≤ max).
- The eight `metadata_*` rows (Image tab, left of Video) are plain live toggles building `MetadataOptions`; toggling one invalidates the metadata/texture/layout caches (§9.5).
- Off toggles read against their cards in both themes: the off track (`toggle_off_track` / `toggle_off_track_hover` in `theme.rs`) is a distinct fill from the card surface with its own hover fill — in dark mode it was previously the exact card colour, so an off toggle merged into the Settings background. Contrast-ratio tests pin the separation.
- `api.rs`: `get`, `get_num`, `set`, `set_num`, `capture`, `apply_values`, `setting_index_for_key`, `settings_search_results`, `app_consequence`.
- `AppConsequence` (`types.rs`) is the live-apply hook: `apply_values` reports which settings need the app to do something beyond writing `Config`. Most rows need nothing; the decode limits (`DecodeMegapixels`, `LargeDecodeThreshold`, `ParallelLargeDecodes`, `DecodeMemoryGuard`) exist because decoders run on threads without `&Config`, so `src/app/mod.rs` republishes those values into the atomics in `image_loader/budget.rs`, `large_decode.rs`, `memory_budget.rs`. `texture_cache_vram_limit_mb` and `theme` need one too: the cache budget is applied through `MangaTextureCache::set_max_bytes`, and the theme through `ctx.set_theme` plus `windows_env::set_window_dark_titlebar`, which the dialogs, Settings viewport and Stash each re-sync on every frame they draw. That function writes every switch that decides the native frame theme, because Windows honours whichever ran last and none of them alone is enough: `SetWindowTheme("DarkMode_Explorer" | "")` for the caption-button glyphs, window menu and scrollbar; `SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)` for the window's dark-mode colours; `DWMWA_USE_IMMERSIVE_DARK_MODE` (20, or 19 before 20H1) for the compositor's own copy of the intent. All three are *hints* Windows re-derives from the system setting, so on Windows 11 build 22000+ it also writes the explicit `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` / `DWMWA_BORDER_COLOR` from the app's own chrome tones — that is what actually outranks the OS theme (the VS Code / Terminal / Explorer approach). `WM_NCACTIVATE` is then re-sent (only for a window that has a non-client area) so the bar repaints instead of waiting for the next focus change. Two failure modes made the per-frame sync necessary: setting only the DWM half left the caption bar on the OS theme whenever the app theme differed from it, and latching on the last `(hwnd, dark)` pair let a reused window keep a stale bar. The record is checked before any syscall, so a themed window costs one mutex lock, and the repair is scheduled from the `WM_SETTINGCHANGE` the app's own wndproc receives — never from a timer.
- Presets (`presets.rs`): `presets_dir()` (`:470-482`) under `<config dir>/presets/`; built-in `default` only (`BUILTIN_PRESETS` `:695-697`, embedded `assets/presets/default.ini`), read-only, regenerated/overwritten from the embedded template (`ensure_builtin_presets_in` `:494-503`, `is_builtin` true iff trimmed name equals `"default"` `:505-507`); user presets (`USER_PRESET_NAME = "user"`, `src/config/paths.rs:24`, `ensure_user_preset_in` `:600-611`), sanitized (`sanitize_preset_name`, reserved names, rename/delete/reset). `Config::load_from_dirs` resolves remembered `active_preset` or the first user preset else creates `user.ini` (`src/config/io.rs:75-129`, `resolve_active_preset_in_dir` `:132-145`); `Config::save` writes the active preset (never a builtin) and refreshes `state.ini` (`io.rs:396-405`).
- Legacy `config.ini` is no longer loaded as live config; it is a legacy format/migration template (`assets/config.ini`, 775 lines). `Config::migrate_legacy_config_in_dirs` (`io.rs:183-284`) looks for `config.ini`, `rust-image-viewer-config.ini`, `setting.ini` (`CONFIG_FILE_NAME` / `LEGACY_CONFIG_FILE_NAME` / `LEGACY_SETTINGS_FILE_NAME`, `src/config/paths.rs:17-26`; `find_legacy_config_in_dir` io.rs:147-159) in the config dir first and the exe dir only if no `presets/user.ini` and no `state.ini`; parses via `INI_ALIASES` (`src/config/ini_aliases.rs`), writes `presets/user.ini` if it and state are absent, else a non-clobbering `presets/legacy.ini`, `legacy-2.ini`, … (`next_non_clobbering_legacy_preset_name` io.rs:161-175), migrates state fields if `state.ini` is absent, then best-effort removes the legacy file (`io.rs:281-283`).
- `state.ini` (`STATE_FILE_NAME = "state.ini"`, `paths.rs:19`; `Config::state_path()` `io.rs:47`) holds non-preset runtime state under `[State]`: `active_preset`, `muted_state`, `volume_state`, `show_breadcrumb_bar`, `last_update_check_unix` (`StateFile` `src/config/state_file.rs:10-18`; parser `io.rs:286-324`, writer `io.rs:346-378`). `[State]` is never stored in preset files.
- Preset loading is one path (`apply_preset_content` in `src/config/defaults.rs`): parse the file, apply its values, then run every legacy binding migration (`migrate_legacy_bindings`). `parse_preset_detailed` records which keys the file actually mentioned, so the `reset_zoom` upgrade runs only when neither `manga_reset_zoom` nor `masonry_reset_zoom` is present, and it appends `mouse_left_double` to a custom binding instead of replacing it. Startup and Settings preset loads go through it, and the legacy `config.ini` import calls the same `migrate_legacy_bindings` from `parse_ini`. A migrated user preset is rewritten in place (never a built-in), so migrated bindings and new keys persist instead of being re-derived every launch.
- The window itself is drawn in `src/app/settings/` (`modal`, `tabs`, `rows`, `widgets`, `presets`, `values`, `actions`, `row_menu`) as a **separate egui viewport**, searchable, with live apply. The Files tab also carries one action that is not a preset value: **Set as default app** re-runs the installer's association registration (`register_supported_file_associations` in `src/app/platform.rs` — ProgIds `RustImageViewer.Image/Video/Raw` under `HKCU\Software\Classes` plus each extension's `OpenWithProgids`, groups taken from `file_association_groups` reading the `image_loader` extension constants, then `SHChangeNotify(SHCNE_ASSOCCHANGED)`); the same three groups are declared for the installer in `Cargo.toml` packager metadata.
- Adding a setting means one entry in `table.rs`, one arm in `value_of` and one in the matching `set_*` in `accessors.rs` — the settings window and presets pick it up without further edits. The legacy `assets/config.ini` does not: `parse_ini` routes a key only through `INI_ALIASES`, so a setting that should also work from that file needs one more row there; the two are always edited together.
- Invariant: `assets/presets/default.ini` must stay byte-identical to `render_preset("default", true, capture(&Config::default()))`, enforced by `default_asset_is_byte_identical_to_render` in `src/settings_registry/tests.rs` (36 tests). `Config` (`src/config/config_struct.rs:15`) has 131 fields.
- Format lists: `SUPPORTED_IMAGE_EXTENSIONS` / `SUPPORTED_VIDEO_EXTENSIONS` (`src/image_loader/types.rs`), `RAW_IMAGE_EXTENSIONS` (`src/image_loader/constants.rs`) and the packager `file-associations` in `Cargo.toml` (also read by `file_association_groups` in `src/app/platform.rs`) must change together.

### 12.4 Windowing and transitions

The app distinguishes floating, solo fullscreen, Long Strip, Masonry and Gallery fullscreen. Transition state preserved (`src/app/window/fullscreen.rs`, `src/app/window/layout_apply.rs`, `src/app/fullscreen/view_state.rs`): floating size/position, per-image fullscreen view memory (only after explicit interaction), retained media placeholders, masonry runtime signatures so a warm cache survives a solo detour, and a titlebar-specific restore path separate from generic fullscreen toggles. On Windows, native maximize/restore is used inside the transition so it feels native rather than an instant borderless snap. The `#1` floating view itself is snapshotted on entry (physical outer centre, inner size, pixels-per-point and exact zoom/target/velocity/offset/inside-window lock/size cap) and restored on a non-reset exit once the window reaches its target. **0.5.9 (`51cff7b`, `b594648`, `6587c8d`)**: every strip layout's runtime cache is suspended (not cleared) across a floating/solo round-trip (`src/app/manga/strip_return.rs:52-61`, `src/app/app_loop.rs:520-529`, §6.15), and titlebar restore from solo fullscreen exits to floating while remembering solo fullscreen (`src/viewer_mode.rs:284-303`, `src/app/window/fullscreen.rs:141-150`, §12.1).

The app supports independent secondary viewports (Settings, Stash, and detached confirmation dialogs). Closing the viewer while secondary windows remain open parks the viewer off-screen (`windows_env::park_window_offscreen`, which also DWM-cloaks it and gives it the tool-window style so a display topology change cannot expose it) instead of terminating the process. Reopening a file or activating an item from Stash instantly restores the viewer (`unpark_window_offscreen`), re-applies any parked fullscreen camera, or re-enters fullscreen directly if it was closed in fullscreen. That path is `ImageViewer::show_viewer_window_if_hidden` (`src/app/exit.rs:123`), which calls `restore_parked_viewer_rect` (`src/app/exit.rs:348`, private) with its fullscreen branch at `src/app/exit.rs:157-192` (`request_borderless_fullscreen_rect`, `pending_media_layout`, `parked_fullscreen_view` restore, `arm_parked_reveal_if_cloaked`); the incoming-file wrapper is `reveal_viewer_for_incoming_file` (`src/app/exit.rs:333`). The reopen writes the remembered physical rectangle before any point-based viewport command, since those convert with the scale of the display the window was parked on, then re-asserts it for `VIEWER_PLACE_FRAMES = 4` (`src/app/exit.rs:10`) because the move crosses displays and the OS answers with a DPI adjustment. If the window is still cloaked when it is unparked, the startup reveal state is armed against the target rectangle (`parked_reopen_reveal_state` `src/app/exit.rs:16`) so the stale parked swapchain frame is never shown (with its usual timeout fallback). Before parking, queued placements and an in-flight covered transition are cancelled (`cancel_viewer_placements_for_park`) so nothing drags the parked window back on screen. Between folder files, floating mode preserves its window position and size ceiling (`floating_mode_remember_position`).

**Covered transitions.** Every placement that can flash uses one pipeline (`src/windows_env.rs`, `src/app/window/display.rs`, `src/app/app_loop.rs`): a floating↔fullscreen toggle in any mode (solo, Long Strip, Masonry, Gallery, titlebar reentry, empty view), a native maximize/restore, a cross-monitor Win+Shift+arrow hop or DPI change, and a deferred floating resize. Three parts cooperate:

1. **The cover.** A reusable layered topmost click-through popup (`RustImageViewerResizeGhost`, with DWM's frame removed and transitions disabled) stands over the placement. Before the rectangle is posted, the app hands over the last presented frame as an opaque top-down DIB (`set_pending_cover`); normal placements aspect-fit the whole frame, while a Fullscreen → Floating cover crops the solo media quad (fractional edges round inward, clamped to the frame) and aspect-fills it into the floating target, centre-cropped to its aspect, so fullscreen background bars never enter the cover and the target is filled edge to edge with media pixels. A `StretchBlt` failure refuses to store a blank cover. `post_window_rect` queues the rectangle as `WM_PLACE_RECT`, which the window procedure applies after the frame has been presented; when no screenshot is ready, the handler stands a solid background cover over the target instead (`cover_required`).
2. **The cloak.** The main window is DWM-cloaked (`DWMWA_CLOAK`) only after the opaque cover is on screen and flushed (`DwmFlush`), and never while startup, exit or the floating zoom stage already owns the cloak.
3. **The reveal tracker** (`TransitionCloakState`). A frame counts only when it is final for the new layout and the live window rectangle matches the target within 2 px. After `TRANSITION_PAINTED_FRAMES = 2` such frames, the tracker flushes, uncloaks the main window *underneath* the still-covering ghost, and hides the ghost one painted frame (or the 50 ms `GHOST_UNCLOAK_HOLD`) later, so the desktop is never composed between a hidden ghost and a still cloaked window. A 250 ms `TRANSITION_CLOAK_CAP` and a generation-tagged `WM_GHOST_DOWN` safety timer (500 ms) guarantee a reveal even if the UI thread stalls. Retargeting a rapid Win+Shift+Left/Right burst keeps the cover up under a new generation, so a stale timer can never take down a newer cover.

All of this is gated on `startup_window_shown`, `startup_window_cloaked`, `IsWindowVisible` and `DWMWA_CLOAKED`, so none of it runs against a window that has not appeared yet.

**Deferred layouts.** A placement is posted (`pending_viewer_rect`) but the fit is not applied while the window is still moving: `pending_floating_layout` and `pending_fullscreen_layout` wait until the content rectangle reaches the target size (2 pt tolerance) or a 120 ms timeout expires (`PENDING_FLOATING_LAYOUT_TIMEOUT`, `PENDING_FULLSCREEN_LAYOUT_TIMEOUT`, `FLOATING_LAYOUT_SIZE_TOLERANCE_PT = 2.0`). This keeps the current zoom/render on screen through the resize instead of painting a small floating picture inside the still-fullscreen window (or a fullscreen-sized frame inside the shrinking one), and it is what makes a strip → floating exit keep its fullscreen-fit frame. A floating double-click reset is deferred the same way: the old zoom and pan stay frozen until the window reaches the fit size, then only the view switches (no second resize). Fullscreen readiness checks the actual target rectangle (work area when natively maximized; work area for windowed fullscreen with a visible taskbar; whole display otherwise) *and* the outer window rectangle, not just the viewport size, so a same-resolution second monitor is told apart. The floating view snapshot is restored through the same wait, and a maximize restore keeps its anchor when the titlebar restore arms a floating refit.

**Native maximize/restore.** `request_native_maximize` posts `WM_NATIVE_WINDOW_STATE` with the target rectangle and an optional park rectangle; the window procedure runs `ShowWindow` inside a covered call (`CoveredCallGuard` prevents nested covered transitions, `RestoreWriteGuard` keeps the geometry guard out). A maximized window is parked on its own display first, so `WM_GETMINMAXINFO` sizes it for the right monitor; a restore lands on the pre-maximize anchor rectangle instead of an async `OuterPosition` reassert. The same covered path handles the `WM_SYSCOMMAND` maximize/restore the shell sends (Win+Up's maximize is refused as a chord; minimize and restore-from-minimized pass through untouched).

**DPI and Win+Shift+arrow.** `WM_DPICHANGED` is answered with one final rectangle computed *before* winit handles it: the chord anchor's destination display for a floating move, the destination display's fullscreen/work-area target for a fullscreen move, or the zoom settle target during a floating zoom session. Every nested placement winit generates is rewritten to that rectangle in `WM_WINDOWPOSCHANGING` (`force_windowpos_rect`), the physical size from before the change is restored (Windows keeps the logical size, which would rescale the window), and the pre-scaled rectangle is never recorded as settled or filled with the background. The shell's own chord placement is rewritten in the same message pass to the neighbour-display position, so the visible jump into a seam corner never happens; `WM_GETMINMAXINFO` pins the maximize target to the display holding the window centre outside a chord and is left to the shell during one, so a carried maximized window can land on the new display. Settled rectangles, the chord anchor and the `Win` key stamp keep every later geometry pass from dragging the carried window back, and the chord watcher re-asserts the carried position if one still does.

**Native drag.** A primary floating drag past the deadzone hands the move to Windows' modal move loop (`start_native_window_drag` posts `WM_NCLBUTTONDOWN(HTCAPTION)` with signed cursor coordinates). Inside the loop the compositor owns the window: position-only `WM_WINDOWPOSCHANGED` steps are kept from winit (no repaint per OS step), `WM_PAINT` / `WM_ERASEBKGND` are validated away while the window is only translated (a real `WM_SIZE` resumes them), and `WS_THICKFRAME` is filtered from `WM_STYLECHANGING` so winit cannot restore the sizing border (and Aero Snap). On exit the settled rectangle is recorded once and the left-button release winit would have posted is synthesized at the cursor.

**Exit.** `begin_fast_app_exit` calls `hide_all_app_windows_for_exit` first: every top-level window owned by this process's UI thread is DWM-cloaked and `SW_HIDE`n, followed by one `DwmFlush`, so no teardown frame reaches the screen. It then sets `should_exit`, cancels the zoom stage, saves the side windows' geometry and discards runtime work. The exit path owns the cloak from there; covered-transition cancellation never uncloaks into a visible desktop.

Secondary windows (Stash, Settings) persist positions in physical pixels to prevent DPI scale drift across mixed-DPI displays, and restore their normal rectangle before maximizing (never writing a rectangle after maximizing, which fought the maximized frame). When secondary windows remain open, the secondary-window exit dialog is `src/app/dialogs/exit.rs`.

A next/previous media swap in floating solo that changes the client size arms one pre-distort frame (`apply_floating_layout_for_media_swap`, `arm_floating_resize_pre_distort`, `draw_floating_resize_pre_distort_frame`): the new media fills the old-client surface media-only and the native rectangle is written before Present, so the compositor's non-uniform scale into the new client lands exactly on the media's target aspect and the next frame's resized surface paints the same geometry. This replaces the visible one-frame stretch of the media/old surface without an extra frame or any CPU rescale, and chrome returns on the next frame at the new size. `floating_center_stable_outer_pos` places that resize around the window's centre (navigation swaps and zoom-resize alike) instead of anchoring the new inner size at the old top-left corner, so a window that was never dragged stays centred on its display. The pre-distort frame is skipped while a cover, a deferred layout, a native move, the zoom stage, a retained placeholder or a hidden/startup window owns the frame, so it only ever compensates the ordinary media swap.

File actions that leave the process (`src/app/files/location.rs`) share one path each: `reveal_path_in_file_explorer`, `open_path_in_default_app`, and `open_path_with_shell_dialog` (`SHOpenWithDialog`, `OAIF_ALLOW_REGISTRATION | OAIF_EXEC`, modal to the viewer HWND). The picker is a shell dialog owned by the viewer, so `open_with_dialog_for_path` leaves fullscreen first and parks the path in `pending_open_with_path`; `drive_pending_open_with` retries it each frame until the window is back (`OPEN_WITH_FULLSCREEN_EXIT_FRAMES = 3` maximum).

### 12.5 Input

- `src/app/input/input.rs`: `handle_input` and `draw_controls` (the whole chrome).
- `src/app/input/bindings.rs`: binding evaluation (`action_binding_triggered`, `_down`, `binding_held`, mouse variants, autoscroll axis speed).
- `src/app/input/actions.rs`: `run_action` and the pan/zoom/goto-file action helpers.
- `src/app/input/shortcuts.rs`: priority layers — video playback, then marked files, then page-repeat for manga.
- `src/app/files/shortcuts.rs`: global file-action shortcuts (mark, rename, delete, copy/paste).
- `src/config/bindings.rs`: `InputBinding`, the binding token model (held modifiers plus a key, a mouse button with a click count, or a wheel axis), so `ctrl+shift+a`, `shift+mouse_middle_triple`, `ctrl+scroll_left` and `ctrl+shift+alt+scroll_up` parse, match and round-trip through the preset file alike. Plain/Ctrl/Shift wheel tokens keep their dedicated variants; every other combination is `ScrollWithModifiers(ScrollDirection, ShortcutModifier)`. Panning is split on the same rows: the drag actions (`pan`, `manga_pan`, `masonry_pan`) keep only mouse-drag panning, while per-direction actions (`pan_up`/`pan_down`/`pan_left`/`pan_right` and the manga/masonry equivalents) hold their wheel and key bindings. `src/config/actions.rs` holds `Action` and the name table; `src/config/binding_text.rs`, `keys.rs`, `ini_sections.rs`, `ini_text.rs` format/parse the text side.
- `src/app/input/numpad.rs`: physical numpad state from the Windows keyboard hook (`record_numpad_transition`, scan code + `LLKHF_EXTENDED` flag). egui maps winit's numpad keys onto their main-keyboard `egui::Key`s, so shortcut matching reads this snapshot to tell `numpad1` from `1` (and the NumLock-off navigation keys apart too).
- **`WH_KEYBOARD_LL` PID-scoped hook** (`windows_env::install_win_arrow_swallow`, `src/windows_env.rs:5619+`): one low-level keyboard hook installed once on the UI thread that owns the window and message pump (a separate thread was tried first and Windows delivered nothing to it although it pumped as well). `win_arrow_swallow_hook` records every key transition's numpad state and modifier bitmask into atomics, then swallows Win+Left / Win+Right / Win+Up only while the foreground window belongs to this process (`GetWindowThreadProcessId(GetForegroundWindow()) == GetCurrentProcessId()`, `focused_app_window` / `app_window_focused`, `windows_env.rs:5473-5483`) and Shift is not held — with another app focused the chord goes to `CallNextHookEx` and the shell keeps it. It consumes the matching key-up only when the press was swallowed. Win+Down/minimize passes through untouched; the chord's snap transition is refused in place (`refuse_snap_placement`, `disable_window_transitions`).
- Capture Input (`SettingsCapture` in `src/app/state.rs`, driven by `src/app/settings/row_menu.rs`): armed from a row's scan button or its right-click menu, it owns the dialog while open and suppresses every other app shortcut. It polls in event order (keys, wheel, Mouse Area clicks), folds held ctrl/shift/alt into the captured token (wheel included: `alt+scroll_up`, `ctrl+shift+scroll_left`, …), settles single/double/triple clicks over egui's own 300 ms / 6 px threshold, and only completes a key binding after every held modifier is released. Clicks are ignored for `CAPTURE_START_GRACE_SECS = 0.25` after arming (`row_menu.rs:928`) so the click that opened the modal cannot bind itself, and the result is committed with check, cleared with rotate-ccw, or dropped with x. egui's built-in `Ctrl+Q` quit and `Ctrl+Plus`/`Ctrl+Minus`/`Ctrl+0` zoom shortcuts are disabled app-wide, so they cannot shadow a captured chord.
- `wheel_steps_from_input` (`src/app/input/shortcuts.rs`): both wheel axes share one normalization and one set of action bindings. Each axis has a power multiplier, a per-event step cap and trackpad points per tick (`scroll_*` settings), `invert_*_scroll` flips the interpretation only, and every event is split into all eight ctrl/shift/alt buckets per axis (`WheelSteps::y_for`/`x_for`), so multi-modifier wheel bindings match exactly like plain ones. `scroll_left`/`scroll_right` are bound and handled exactly like `scroll_up`/`scroll_down`. Discrete actions fire once per physical detent, not once per frame of egui's smooth-scroll tail.
- `Action::Minimize` and `Action::Close` exist in the `Action` enum and parse from legacy names (`"minimize"`, `"close"`, `src/config/actions.rs:90-91,183-184`) but are **unexposed**: no Settings shortcut row, no `run_action` arm; they only appear in the solo discrete-action classification (`src/app/ui/texture.rs:147-148,485-486`). `Action::Exit` is the implemented quit.

Priority order in `handle_input`: skip everything when the window is not focusable or a modal / file menu is open → global marked-file shortcuts → Ctrl-primary mark → video priority → normal bindings.

### 12.6 Overlays and seekbars

- `src/app/video/seekbar.rs` (`draw_webp_fps_controls`), `seek_mode.rs` (drag-seek gesture and the main video seekbar), `src/app/media/gif_seekbar.rs` / `webp_fps.rs` (animated media), `src/app/manga/video_controls.rs` (strip/masonry video controls and seekbars).
- `update_bottom_overlays_visibility` (`src/app/video/tracks.rs`) decides what is on screen per frame; `pointer_over_shortcut_blocking_ui` (`src/app/ui/overlays.rs`) keeps shortcuts from firing under the pointer; the wheel guard (`MEDIA_SLIDER_WHEEL_GUARD_DURATION = 500 ms`, `src/app/mod.rs:2128`) keeps a slider drag from being stolen by a zoom action.
- `latch_bottom_overlays_hidden` (`src/app/ui/overlays.rs`) runs on every mode transition (`mode_transition`) and on `toggle_strip_mode`: a switch must not reveal the overlays by itself, so the pointer position that triggered it is remembered and `update_bottom_overlays_visibility` keeps the seekbar, the layout-mode stack and the zoom HUD down until the pointer leaves that spot. Video loads do not open the seekbar either — only hover and interaction do.
- Audio/subtitle popups are in `src/app/video/tracks.rs`; external subtitle discovery matches the video stem (`external_subtitle_options_for_video`).
- Pointer menus are constrained above the bottom seekbar while it is visible (`bottom_seekbar_occupancy` / `menu_available_rect` in `src/app/ui/menu.rs`, keyed on the `show_video_controls` latch in both Solo and strip), so a menu clicked near the bottom edge moves up instead of sliding under the bar.
- A committed video seek is served by `position()` (`src/video_player/player_seek.rs`) until a real query lands near the target (or 2.5 s pass): while the pipeline flushes and prerolls, raw queries answer 0/nothing, which flashed the Solo and strip seekbar thumbs to the left edge for a few frames after every release/click. Animated-image seekbars seek synchronously and are unaffected.
- Loading spinners take priority over tile play glyphs, including while an async animation prep is in flight (`manga_anim_preps` counts as loading in `src/app/manga/draw_item.rs`). Tile play glyphs fade with `manga_play_button_opacity` (Settings → Appearance → Play button, default 33%). The animated-image play/pause transport reuses the video transport icon (`video_control_icon_button`), Solo and strip alike.
- Solo Fullscreen / Floating Solo failure view (`src/app/ui/draw_image.rs::draw_solo_media_error`): the centered `X` plus the real decode/playback text, verbose and selectable, with a Copy button — the missing-GStreamer notice is reserved for when GStreamer genuinely is not installed. The card is a `ScrollArea` with its own `solo_error_panel_rect`, and that rect is what splits input: inside it left-click select, drag-select, wheel scroll and Ctrl+C belong to the text, while right-click still runs the normal Solo zones (center back/fullscreen, outer 1/9 previous/next, Ctrl+right-click file menu). Without the rect, the card would swallow the navigation the rest of Solo provides.

### 12.7 Stash and marked files (`src/app/stash/`, `src/app/files/marks.rs`)

- Dedicated secondary native viewport titled `STASH_WINDOW_TITLE = "Stash"` (`src/app/stash/open.rs:10`).
- Pinned tile gaps and fixed tile sizing ensure stable geometry without grid jumping during resize.
- Multi-select (rubber-band drag, click selection, Ctrl+A), context menu actions, and chips. The menu is a list of `StashMenuEntry` values (actions plus separators), so `Open File Location`, `Open in Default App` and `Open With...` form their own group. The delete action is labelled **Remove from Stash** (`StashAction::DeleteFromStash`, `src/app/state.rs:691`); `StashAction::Delete` is the Recycle Bin deletion. `StashAction` variants at `src/app/state.rs:665-681`; tooltips `src/app/stash/selection.rs:231,235`.
- Command-bar buttons show their hover text *above* the button (`stash_toolbar_tooltip`, `src/app/stash/draw.rs:1022`), where the default placement would sit under the pointing-hand cursor; the bar reserves `STASH_COMMAND_BAR_TOP_MARGIN = 36` pt (`stash/draw.rs:33`) at the top so the card fits inside the viewport, and the helper mirrors the text into the accessibility description/label.
- Full keyboard navigation: arrow keys navigate the grid, `Enter` opens the selection in the viewer in-place (preserving current view mode), `Delete` removes items from the stash, and `Esc` deselects or dismisses dialogs.
- Early hover preview cards and a collapsible details column with dimension-capped decode (`src/app/stash/details.rs`).
- Accepts external drag-and-dropped files.
- Persisted to `<config dir>/stash.tsv` across sessions (`STASH_FILE_NAME` `src/app/stash/store.rs:11`, header `# rust-image-viewer stash v1` `:14`, `StashEntry { path, media_type, width, height, size_bytes, modified_secs }` `:19-27`). The files themselves stay in place.
- **Marked set == stash set** during a session: `stash_remember_paths` (`src/app/stash/store.rs:179-196`, "Stashing is marking: the mark set and the stash are the same set") writes both `stash.entries` and `marked_files: HashSet<PathBuf>` (`src/app/mod.rs:331`), called from `toggle_mark_for_index` (`src/app/files/marks.rs:139-159`), `mark_all_files`, clipboard ops (`clipboard.rs:54`), stash drag-drop (`stash/open.rs:173`); unmark removes both (`stash_forget_paths` `store.rs:199+`, `marks.rs:146-151`); `load_stash_from_disk` restores `marked_files = entries.keys()` (`store.rs:139`). `StashState.selection: HashSet<PathBuf>` (`src/app/state.rs:713-714`) is the UI multi-selection inside the Stash window ("the tiles outlined as chosen, independent of the marks") — do not confuse it with `marked_files`.
- Clipboard copy/cut: `FileClipboardOperation::{Copy, Cut}` (`src/app/state.rs:13-16`); `prepared_clipboard_paths: HashMap<PathBuf, FileClipboardOperation>` (`src/app/mod.rs:333`) marks which marked paths are on the system clipboard as copy vs cut; visuals `FileMarkVisual::{Preview, Marked, Copied, Cut}` (`state.rs:19-24`, `marks.rs:334-336`, `stash/selection.rs:43-48`). Copy/cut writes the shell file list (`write_shell_file_list_to_clipboard`), adds paths to marks + stash (`clipboard.rs:31-56`), sets the prepared clipboard; `auto_unmark_after_paste` clears marks after a successful paste (`settings_registry/table.rs:607-611`). Copy/Cut/Paste/Delete fall back to the current/hovered file when nothing is marked (`clipboard.rs:8-29`).

### 12.8 File mutations, confirmation dialogs, and undo/redo (`src/app/history.rs`, `src/app/dialogs/`)

- Detached, vertically resizable modal viewports for destructive file operations: delete confirmation, rename confirmation, and undo/redo confirmation (`src/app/dialogs/confirm.rs`, `history.rs`, `window.rs`).
- Handles native titlebar close buttons, `Esc` to cancel, and `Enter` to confirm.
- In-memory undo/redo stacks (`undo_history`, `redo_history`) bound to `Ctrl+Z` and `Ctrl+Y`.
- Actions supported: `HistoryAction::{DeleteToRecycle, DeleteFromStash, Rename}` (`DeleteToRecycle` verifies items remain in the Recycle Bin before undoing restore; actual deletion goes through the `trash` crate; `DeleteFromStash` keeps the file).

### 12.9 Floating scroll zoom (`src/app/floating_zoom.rs`, `src/app/window/floating_zoom_driver.rs`, `src/windows_zoom_stage.rs`)

Wheel zoom in the floating window cannot go through egui: resizing the real window per frame both flashes and races the compositor, so the gesture runs on a **native layered overlay** and only the final state is handed back. Three files, one pipeline:

1. **Math** — `FloatingZoomState` (`src/app/floating_zoom.rs`) is the whole geometry of a gesture: `centre` is captured once at gesture start and never re-read from a rounded window rect, so repeated notches cannot drift the window; `toward_w` accumulates notches and `drawn_w` chases it through an exact analytical critically damped (`zeta = 1.0`) spring in *log* width space (`FLOATING_ZOOM_SPRING_OMEGA = 30`), so motion is `C^1`, framerate-independent, and never overshoots; `per_notch = config.zoom_step ^ 13` (`FULLSCREEN_EQUIV_FRAMES_PER_NOTCH`) because one Windows 3-line notch feeds egui's `smooth_scroll_delta` for 13 frames at 60 Hz, so floating and fullscreen zoom feel identical. **Stage 1** grows the window from its fitted size up to `cap_w` (fit-to-monitor, or the locked window size when `floating_zoom_inside_window_locked`); the picture rect is a cover-fit, so there are never black bars. **Stage 2** starts past `cap_w`: window and picture grow together and zoom is cursor-anchored (`anchor`, clamped into the window) with free pan; zooming back below the `cap_w + 25%` home-return zone telescopes `pan` back through `home_share`, arriving at `(0, 0)` exactly at `cap_w` — the reverse gesture retraces the forward one instead of jumping home. Window rects quantize *outward* around the captured centre, which is what makes fractional DPI scales and odd sizes free of 1 px wobble.
2. **Stage window** — `ZoomStageWindow` (`src/windows_zoom_stage.rs`) is one reusable `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` popup kept above `main_hwnd`, with DWM transitions disabled. It ignores `WM_DPICHANGED`: its rectangles are always placed in physical pixels, so letting the default procedure apply the OS-suggested rect would misplace or resize it across mixed-DPI monitors. Pixels are produced by a rayon-parallel 32.32 fixed-point bilinear resampler (`resample_rgba_to_bgra`) into a premultiplied-BGRA DIB, then committed **atomically** with `UpdateLayeredWindow`. The DIB is bucketed to 256 px capacity steps (`dib_capacity_bucket`), so a resize burst reuses one kernel allocation; pixels outside the picture rect are filled with the background colour, so free pan never smears edge columns. Since 0.5.5 the resampler works from a cached L3-resident 2×-target proxy (capped 2560 px, built once per source buffer), and a pure pan repositions the DIB without resampling. Commits are paced to the compositor through `dwm_composition_refresh_count` (`DwmGetCompositionTimingInfo().cRefresh`) with `dwm_flush` as fallback, so the stage never outruns VSync and never halves the refresh rate.
3. **Driver** — `FloatingZoomSession` (`src/app/window/floating_zoom_driver.rs`) runs each frame from `app_loop` between texture update and layout. Entry (`handle_floating_wheel_zoom_stage`) requires `is_floating_zoom_stage_eligible` (solo, not fullscreen/maximized, no modal/menu/resize/pan/seek, no rotation, source pixels available); it places the stage, commits frame 0 **before** cloaking `main_hwnd` (a zoom-out otherwise shows a 1-frame hole) and cloaks it only after one composition. From then on the real window is invisible and egui skips its layout (`skip_cloaked_zoom_travelling`). `Travelling`: step the spring, resample, commit; wheel deltas are consumed from Win32 directly, not from egui, so a burst can never be replayed twice. The app also keeps painting the frozen solo media at the frozen `zoom`/`offset`/flip into `main_hwnd` (`paint_solo_media_only`), so both flip-discard backbuffers hold the picture instead of the clear colour if DWM exposes the cloaked window during a cloak/MPO/G-Sync transition (only existing textures and GPU surfaces are read; a failed GPU video paint falls back to the existing `video_texture`). When the spring rests, a 60 ms `FLOATING_ZOOM_SETTLE_GRACE` keeps the session open and the repaint scheduler idles through it, so rapid scroll bursts pay no cloak/uncloak cost while a settled static image costs no resamples. `Settling`: convert to exact `(zoom, offset)` (`to_eframe_state`, cover-fit aware, so the handoff is 0 px), resize and reposition `main_hwnd` under the stage, wait for 2 matching client sizes (or 150 ms), then uncloak → `dwm_flush` → hide stage → hand off input. Ordering matters: the stage must leave the screen before any message can land on it. The reveal is gated on the live client size, renderable media and painted frames, with the soft/hard settle timeouts as fallbacks; a key interrupt freezes the spring, syncs the view and takes the same path. A `WM_DPICHANGED` triggered by the settle is answered with the zoom's target rectangle (`set_zoom_settle_target_rect`), never a stale chord or settled rectangle. **Input handoff**: `zoom_hwnd` queues primary/secondary/middle/X-button events; on reveal they are replayed exactly once in one of seven resolved shapes (`handoff_zoom_stage_inputs`): direct or split double-click (`FloatingPrimaryDoubleClickState` unifies stage and window clicks, `double_click_grace_period` plus a 12 px radius), direct or split right-click, Mouse4/Mouse5, middle-click autoscroll, and a still-held primary press handed to resize/move/pan. A pending key press freezes the spring first (`prepare_floating_zoom_stage_for_input`) so keyboard actions run on the zoomed state instead of being overwritten by the driver later in the frame. `sync_main_window_cursor_pos` sends a 1 px-nudged then exact `WM_MOUSEMOVE` *synchronously* because winit deduplicates a repeated cursor position and would otherwise leave egui's pointer at `None` after the stage disappears.

Guards worth remembering: `floating_zoom_settled_zoom` stops autosize from snapping the window back over a just-settled zoom, `floating_drag_threshold_crossed` applies a 4 px deadzone before a floating drag moves the window (past it a primary drag hands the move to the native move loop, §12.4), `pan_last_cursor_phys` keeps panning smooth when the pointer leaves the window, and the stage is cancelled (`cancel_floating_zoom_stage_immediately`) on exit paths and media changes. `FLOATING_ZOOM_SETTLE_GRACE = 60 ms`, `FLOATING_ZOOM_SETTLE_TIMEOUT = 150 ms`, `FLOATING_ZOOM_SETTLE_HARD_TIMEOUT = 500 ms`, `FLOATING_ZOOM_UNCLOAKED_REVEAL_FRAMES = 2` (`src/app/floating_zoom.rs:6-32`). **38 unit tests** in `src/app/floating_zoom.rs` (1 `#[ignore = "release benchmark over a synthetic 7968x5320 source"]` at `:3844`) cover the spring, quantization, home-return telescope and double-click resolution; **2** in `src/windows_zoom_stage.rs` cover the DIB capacity bucket; **1** in `src/app/window/floating_zoom_driver.rs`; `src/app/ui/zoom.rs`, `zoom_at.rs`, `zoom_steps.rs` and `ui/floating_resize.rs` have none.

The reveal is what removed the black flash a phase-1 resize used to show. `main_hwnd` is uncloaked *under* the still-opaque stage rather than being resized behind a cloaked window, and the stage only hides once `FLOATING_ZOOM_UNCLOAKED_REVEAL_FRAMES = 2` matching frames have been presented (with `SurfaceConfig::LOW_LATENCY`, presenting frame 2 guarantees frame 1's GPU work retired). The `Settling` step is a pure function, `evaluate_floating_zoom_settle`, so the ordering is unit-tested: wait cloaked → uncloak under stage → wait for presented frames → reveal, with a 150 ms soft `FLOATING_ZOOM_SETTLE_TIMEOUT`, a 500 ms `FLOATING_ZOOM_SETTLE_HARD_TIMEOUT` that forces a reveal with a `DwmFlush`, and a key-interrupt path that keeps the stage up for one more painted frame when a shortcut resets the zoom mid-settle.

Setting `RIV_ZOOM_TRACE=1` in the process environment appends every state transition of this pipeline to `<exe dir>/.tmp/zoom-trace/state.log` (`src/app/window/floating_zoom_driver.rs:8-42`): entry success or failure reason, settling starts with their reason, the uncloak under the stage, each reveal branch, key-interrupt reveals and cancels, each with numeric rectangles, counters and phase names (never paths or names). It is the trail that separates "the stage never committed" from "the main window was not ready when the stage left".

### 12.10 Auto-update (`src/updater.rs`, `src/app/update.rs`)

A check is one `GET` of `https://github.com/<owner>/<repo>/releases/latest/download/version.txt` — GitHub's own stable alias for an asset of the newest release — so there is no API query, no JSON to parse and no rate limit to spend. `WinHTTP` does the request (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`, 5 s/10 s timeouts); the response is stripped of one leading `v`/`V` and parsed by `parse_version` (three decimal components, pre-release suffixes rejected).

- `request_check` is guarded by `CHECKING`, and the UI only schedules it on `check_interval` (the user's `update_check_interval_hours`, default 6 h) with `check_for_updates` on. The interval survives restarts: `note_check` (`src/updater.rs:73-76`) stamps `Config.state_last_update_check_unix` (`src/config/config_struct.rs:172`) before the request, persisted as the `state.ini` key `last_update_check_unix` (`src/config/io.rs:320-322` read, `:374-376` write), and `crate::updater::time_until_check(&Config)` (`src/updater.rs:61-70`) turns that stamp into the next deadline, so a relaunch inside the interval asks GitHub nothing. The manual **Check now** in Settings → General → Updates asks immediately and restarts the interval. A found release is stored in `OFFER`; nothing else happens until the chip is clicked.
- The installer is **variant-aware**. `InstallVariant::{ModernBundled, ModernSeparate, LegacyBundled, LegacySeparate}` maps onto the four names the packager produces, and the running variant is read from the build itself: `riv_legacy_build` (set by `build.rs` from the `target-cpu`) and the presence of the `gstreamer` folder the bundled installer drops beside the exe. An AVX2 copy never offers a legacy installer, and a bundled copy never offers one that would rip the runtime out.
- The download writes to `%TEMP%\rust-image-viewer\rust-image-viewer-setup.exe` and is only handed on when it is at least `MIN_INSTALLER_BYTES = 256 KiB` and starts with `MZ`, so a truncated or error-page response is refused instead of executed (`finish_download`).
- No process is spawned from a worker: a finished download lands in `READY`, and `poll_updates` on the UI thread starts it and closes the viewer so the installer can replace it. The file that was on screen travels with it: `poll_updates` hands `current_media_path()` to `run_installer`, which passes it raw as `/R="<path>"` (only the value is quoted — `${GetOptions}` ignores an option that sits inside a quoted argument), and `.onInstSuccess` starts the new exe with that value as its path argument. A bare `/R` still restarts with no path, and because the value is the installer's own argument it survives the UAC re-launch a per-machine install makes. Layout, zoom and folder position are not carried: the relaunched copy opens the file as any single-file launch does.
- The chip is sized from its own label (`update_chip_size`: the dot's inset, its gap and the same `UPDATE_CHIP_PAD = 11` pt on both ends, `src/app/update.rs:22`), and the title-bar cluster reserves exactly that width before layout, so an offer appearing never reflows the window buttons and the pill never carries dead space. `update_chip_rect` centres it on the bar rather than on the cluster, which is laid out from a rect inset below the bar's top edge, and the label's glyphs are centred on the dot instead of on the galley box's descender space.

---

## 13. Observability (`src/diag.rs`, `src/perf_metrics.rs`, `src/app/device_loss.rs`)

> Three levels: the always-cheap counters feeding the optional metrics overlay, the opt-in `env.local`/process-env diagnostics (`RIV_DIAG`, `RIV_MANGA_TRACE`, trace switches) written only when a switch is on, and the always-on failure trails (`panic.log`, `device-loss.log`). When a diagnostic is off, each call site pays a cached `bool` load and nothing else.

### 13.1 Metrics overlay (`src/perf_metrics.rs`, `src/app/manga/visible_index.rs`)

`hdrhistogram` windows give p95 for `Metric::{LoadMediaAsyncMs, MangaDecodeQueueWaitMs, MangaDecodeWorkerMs, MangaDecodeResizeMs, MangaUploadPassMs, MangaUploadTextureMs, MasonryLayoutRebuildMs, MasonrySpatialRebuildMs, MangaVisibleQueryMs, MediaIndexLookupMs, ...}` plus counters (`DecodedImageCacheHit/Miss`, `MangaVisibleQueryRtree/Linear`, `MangaRetryEnqueued/Rejected/StallHeal`, `SoloImageTextureCacheHit/Miss`, ...). `show_fps` turns the overlay on, `show_fps_update_interval_ms` throttles it, and it can anchor to the primary monitor refresh rate. `FPS_IDLE_RESET_AFTER_MS = 350` (`src/app/mod.rs:2089`) resets the smoothed value after idle.

The strip/masonry section adds the screen-priority queue as `SQ queued/dropped/re-keyed` (`MangaLoader::screen_priority_stats` → `work_queue::QueueStats`), which is the counter that says whether the policy is working: Q rising during a fling, D rising with it, and R meaning queued work was re-ordered rather than thrown away.

### 13.2 Diag forensics (`src/diag.rs`)

Opt-in through `env.local` beside the exe (a portable switch, since Explorer passes no env; `KEY=VALUE` per line, `#`/`;` comment lines, CRLF tolerated, optional surrounding quotes / leading `export `, last duplicate wins, only `RIV_*` keys are read, searched in the exe dir then the working directory; a process env var overrides the file for one session — PowerShell `$env:RIV_DIAG='1'`, cmd `set RIV_DIAG=1`):

```
RIV_DIAG=1
RIV_DIAG_DIR=logs            # relative to the exe
RIV_DIAG_FRAME_MS=16         # slow-frame threshold
RIV_DIAG_HANG_MS=2000        # hang threshold
# RIV_MANGA_TRACE=1
```

Also `RIV_LOG` (tracing filter, with `RUST_LOG` as fallback) and `RIV_PUFFIN` (`src/app/runtime_diag.rs:12,25`). When disabled, each call site pays a cached `bool` load and nothing else.

Process-environment-only switches (not read from `env.local` because they must be set before/around a specific run): **`RIV_FS_TRACE=1`** writes a windowing transition trace to `<exe dir>/.tmp/fs-trace/state.log` (`src/windows_env.rs:246-297`) — every rectangle the window was given and in what order, its visibility and Z-order, and what the frames around it were laid out for (`ghost` cover prepared/shown/dropped/hidden, `place` posted placements and native maximize, `maximize`, `style`, `erase`, `state`, `watch`); **`RIV_FS_AUTOTOGGLE=1`** is the driver that toggles fullscreen by itself for that trace (`src/app/window/fullscreen.rs:109`, `windows_env.rs:258-262`); **`RIV_FS_FILL_TEST`** paints the fallback fill in a colour nothing else uses (`0x00FF00FF`, `windows_env.rs:439`), so a transition can be watched to tell a filled moment from the desktop still showing through; **`RIV_ZOOM_TRACE=1`** does the same for the floating zoom stage (§12.9). The `RIV_DIAG=1` trace (`diag::trace`) carries `chord` placement redirects/settles/re-asserts, the `drag` move-loop start/exit/cancel and style filtering, `rect` DPI targets, `icon` and `frame-theme`.

Diagnostics provide: stage segments per frame (`update`, `input`, `texture`, `draw`, `schedule`, `present`), breadcrumbs, counters (`Counter::{Frames, SlowFrames, GstProbes, ProbeWaits, ProbeTimeouts, DimAttempts, DimChunks, DimParked, DimFlushed, DimDropped, AlphaFallback}`), a 1-Hz summary, a watchdog that dumps a hang snapshot (`RIV_DIAG_HANG_MS`, tick 250 ms, repeat 2 s), log files `diag-<pid>-<unix_ts>.log` flushed one line at a time so the tail survives an abort (`panic = "abort"`), 32 MiB cap per file with the 3 newest kept, and the panic report hook (`%TEMP%\rust-image-viewer\panic.log`). `RIV_MANGA_TRACE=1` is an alias for the same sink (its heal-rule lines land there too).

Video work has its own traces under the same switch, written through `trace_lazy` so a disabled session pays nothing for the formatting: which source answered a thumbnail (shell, software, hardware) and how long each attempt took, the preroll/seek/first-sample timings of a hover player, frames delivered versus frames imported, and the rule that blocked or deferred a tile's playback. That is the trail that separates "the decoder is slow" from "the gate never let it start" in a folder of mixed codecs.

A GPU death gets its own trail even with diagnostics off (`src/app/device_loss.rs`): the first uncaptured error of kind `DeviceLost` or `OutOfMemory` writes `%TEMP%\rust-image-viewer\device-loss.log` with DXGI's `GetDeviceRemovedReason` (TDR / driver fault / refused allocation) and the local and non-local VRAM budget and usage, sets a flag the frame loop checks before drawing, and logs `[gpu]` adapter/backend details once at startup. That file is what separates "the driver went away" from "the app leaked VRAM".

`--probe-video`, `--probe-gpu` and `--probe-gpu-play` turn the sink on themselves and run headless (§10.9), because a `windows_subsystem = "windows"` binary launched from Explorer has no console.

### 13.3 Regression checks

`cargo test` runs inline `#[test]` modules under `src/` (no `tests/` or `crates/` directory exists): **986 `#[test]`**, **0 `#[tokio::test]`**, **12 `#[ignore]`** across **54 files** at HEAD. Largest files: `src/app/tests.rs` 276 (1 ignored), `src/video_player/tests.rs` 88, `src/manga_loader/tests.rs` 74 (1 ignored), `src/viewer_mode.rs` 44, `src/windows_env.rs` 41, `src/config/tests.rs` 41, `src/app/floating_zoom.rs` 38 (1 ignored), `src/settings_registry/tests.rs` 36, `src/image_loader/tests.rs` 30 (2 ignored), `src/image_metadata/tests.rs` 24, `src/app/settings/row_menu.rs` 23, `src/metadata_cache/tests.rs` 23, `src/texture_upload.rs` 18, `src/window_geometry.rs` 16, `src/video_player/subtitles.rs` 16, `src/video_player/container_subtitles.rs` 11, `src/app/theme.rs` 11, `src/app/stash/geometry.rs` 11, `src/wgpu_shaders/scaling.rs` 11 (1 ignored), `src/diag.rs` 10. The runtime overlay (§13.1) is the performance regression surface; there is no active Criterion harness (`benches/` exists but is empty). Check commands: `cargo fmt --all -- --check`, `cargo clippy --all-targets` (152 pre-existing diagnostics across 10 files), `cargo test`.

---

## 14. Performance catalogue

> Techniques that make the next visible frame appear now, where each lives, and what it buys — followed by the experiments that were tried and reverted so no one re-runs a dead end. Measurements are the commits' own numbers on the development machine; treat them as relative evidence, not a benchmark harness.

| Technique | Where | What it does |
| --- | --- | --- |
| Delay-loaded GStreamer DLLs | `build.rs` | Maps video DLLs only on first video use |
| Metadata-first open | `src/metadata_cache/`, `src/app/media/load.rs` | Dimensions before decode |
| Latest-only coordinators | `src/app/workers.rs` | A newer request cancels the older one |
| Directory index LRU | `src/media_index.rs` | No rescan per navigation step |
| Persistent dimension cache | `src/metadata_cache/` | No repeated header probes |
| Solo decoded-image cache | `src/app/cache_state.rs` | Warm back/forward navigation (768 MiB weighted, 256 MiB max entry) |
| Directional prefetch | `src/manga_loader/prefetch.rs` | Work follows the scroll direction |
| Screen-priority decode queue | `src/work_queue.rs` | On-screen tiles always start first |
| Off-screen work dropped | `src/manga_loader/prefetch.rs` | A fling stops paying for what it left |
| Urgent visible retries | `src/manga_loader/retry_visible.rs` | On-screen tiles jump the queue |
| R-tree viewport queries | `src/manga_spatial.rs` | Visibility work stays sublinear |
| LOD side buckets | `src/manga_loader/constants.rs` | 15 buckets; no reload churn on tiny zoom deltas |
| Upgrade hysteresis | `src/app/manga/lod.rs` | Tiles do not oscillate between sizes |
| Masonry refine pass | `src/app/manga/masonry_lod.rs` | Sharpening waits for motion to settle |
| Selective mipmaps | `src/texture_upload.rs` | Only when minification is meaningful (`MEANINGFUL_MINIFY_RATIO = 1.15`) |
| Adaptive upload budget | `src/app/manga/mailbox.rs` | Upload bursts cannot cause stutter |
| Video probe gate | `src/manga_loader/probe_gate.rs` | Bounded concurrent pipelines (2–8 permits) |
| Revive windows | `src/manga_loader/revive.rs` | A failed thumbnail costs no retry budget (max 2 revives) |
| Adaptive video frame queue | `src/video_player/state.rs` | Fresher frames, bounded memory |
| Buffer pool reuse | `src/video_player/state.rs` | No per-frame allocation churn |
| GIF sliding window | `src/image_loader/gif_decode.rs` | Bounded RAM on huge GIFs |
| Configurable megapixel ceiling | `src/image_loader/budget.rs` | 256 MP default (up from a fixed 64 MP) keeps huge photos opening |
| Oversized-decode permit gate | `src/image_loader/large_decode.rs` | Above the threshold, rayon-yielding permits bound peak RAM |
| Available-RAM decode guard | `src/image_loader/memory_budget.rs` | One `GlobalMemoryStatusEx` refuses a decode that would thrash the pagefile |
| Animated WebP streaming | `src/image_loader/webp_stream.rs` | First frame now, rest later |
| Off-thread cache writes | `src/metadata_cache/writer.rs` | File I/O off the frame path |
| Hidden cloaked media start | `src/app/bootstrap.rs`, `src/app/window/startup.rs` | No startup flash, valid window rects |
| Startup image prewarm (`dd61246`) | `src/app/startup_prewarm.rs` | Detached `"startup-image-prewarm"` thread probes and decodes the first image while eframe/wgpu boot; the load adopts its receiver and dimension memo |
| Reveal skips redundant window calls (`dd61246`) | `src/app/window/startup.rs:164-198` | `already_placed` skips `set_window_rect`; `Visible(true)` only when not already visible |
| Split scaling tiers + background warm-up (`dd61246`) | `src/wgpu_shaders/scaling.rs` | Fast tier warmed at device creation, predicted heavy tier concurrently; common draws never load a heavy module |
| Direct zune-jpeg / zune-png decode + mmap (`dd61246`) | `src/image_loader/zune.rs:65-247`, `reader.rs:51-77` | Straight-to-RGBA JPEG/PNG via mmap `MediaBytes`, `prefetched_probe` skips a repeated probe |
| Downscale before orientation (`dd61246`) | `src/image_loader/decode_static.rs:213-262` | No-XMP-crop decodes resize the stored frame before rotating, so far less work happens at full size |
| Deferred sibling solo probe (`dd61246`) | `src/app/solo/probe.rs:173-200` | Probe parked until the startup window is revealed |
| Preserved strip cache across solo round-trip (`51cff7b`) | `src/app/app_loop.rs:520-529`, `src/app/manga/strip_return.rs:52-61` | Round-trip re-entry redraws from the suspended runtime cache instead of re-decoding; no synchronous dimension prime when exact dims survived |
| Embedded icon resource, no duplicate bytes (`27c36b3`) | `src/app/ui/app_icon.rs` | Windows reads the icon resource `build.rs` already embedded (`LoadImageW`), removing the second `include_bytes!` copy from `.rdata` |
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
| WGSL GPU texture scaling | `src/wgpu_shaders/scaling.rs` + `scaling_{fast,lanczos3,lanczos2}.wgsl` | Sub-UV crop, rotation, flip, and Catmull-Rom/Lanczos/nearest filter on GPU, with pooled uniforms and a cached bind group per texture; three tiers so cheap cases pay a small shader |
| NV12 WGSL video shader | `src/wgpu_shaders/nv12_video.rs` | Uploads planar Y + UV planes directly and converts BT.601/709/2020 on GPU |
| D3D12/D3D11 zero-copy shared GPU textures | `src/wgpu_shaders/d3d_video.rs`, `src/video_player/{d3d12.rs, d3d11.rs}` | Imports GStreamer shared NT handles directly into `wgpu` DX12 with handle caching and sample retention |
| Vertical manga tiling | `src/manga_loader/tiling.rs` | Splits tall strip images across max-GPU-side tile textures |
| Off-UI `Color32` pixel conversion | `src/texture_upload.rs`, `src/manga_loader/tiling.rs` | Builds `egui::ColorImage` buffers on worker threads instead of the UI thread |
| Native C `libwebp` decode scaling | `src/image_loader/webp_native.rs` | Decodes & downscales static WebP directly inside `libwebp` |
| Embedded EXIF thumbnail fast path | `src/image_loader/exif.rs` | Extracts IFD1 JPEG thumbnails (cap 512 px, 512 KiB) for low-side LOD loads instead of decoding the full JPEG |
| Dedicated below-normal decode pool | `src/manga_loader/ctor.rs`, `types.rs` | 1-6 threads that cannot starve thumbnails on the shared rayon pool |
| Background large-buffer drops | `src/manga_loader/types.rs` (`defer_large_drop`) | `VirtualFree` of a decoded frame runs off the UI thread |
| ISO-BMFF nesting guard | `src/video_player/container_guard.rs` | Refuses a stack-overflowing container before a pipeline exists |

### 14.1 Dead ends, reverted experiments and release commits

| Commit(s) | What was tried | State at HEAD / why it is recorded |
| --- | --- | --- |
| `27c36b3` (kept, trim) | `perf: trim unused JPEG XL, link, net, and duplicate icon bytes` — remove `zune-image` features `webp` and `jpeg-xl` (JPEG XL is gone: JPEG XL support was removed entirely; static WebP goes `libwebp-sys2` → `image` `image-webp`, animated WebP uses `webp-animation`); set `eframe` to explicit features without `links` (drops `webbrowser`/`url`/`idna`), add direct `winit = "0.30"` to keep winit defaults; drop `tokio`'s `net` feature and `.enable_io()`; read the embedded icon resource in `src/app/ui/app_icon.rs` instead of a duplicate `include_bytes!`; switch the synthetic WebP encoder to `image::codecs::webp::WebPEncoder::new_lossless` (`src/image_metadata/multi_tests.rs:524-536`) | Cargo.lock shrank by **52 packages, 0 additions**, including every `jxl-*` crate, `zune-jpegxl`, `brotli-decompressor`, the URL/IDNA chain, `mio`/`socket2`, and `jni*`/`rustc_version`/`synstructure`. Do not re-add `jpeg-xl`/`webp` to `zune-image` or `links` to `eframe`; do not restore `winit` through eframe defaults |
| `c114c00` → reverted by `db8d86c` | `perf: enable turbojpeg by default with SIMD via NASM` — `default = ["turbojpeg"]`, NASM checks in `build-installers.ps1` and all three deploy/manual-deploy/test-deploy workflows, `.cargo/msvc-crt-dll.cmake`, libjpeg-turbo license files, CMake env in `.cargo/config.toml` | Reverted: `default = []` and `turbojpeg` is optional (`--features turbojpeg`), no NASM checks in `build-installers.ps1` or `.github/workflows/*.yml`, `.cargo/msvc-crt-dll.cmake` and `LICENSES/extra/libjpeg-turbo-LICENSE.md` are absent; `.cargo/config.toml` keeps only rust-lld, `-C target-cpu=x86-64-v3` and optional local includes. Do not make turbojpeg/NASM the default again without a new decision |
| `7ec92ac` → reverted by `f3bbf95` | `perf: enable static-dxc for faster DX12 shader compilation` — `wgpu = { version = "30.0", features = ["static-dxc"] }`, `mach-dxcompiler-rs`/`lhash` in Cargo.lock, DXC licenses under `LICENSES/extra/`, attribution script change | Reverted: `Cargo.toml` has plain `wgpu = "30.0"` (no `static-dxc` feature); no `mach-dxcompiler-rs`, `lhash` or DXC license files remain. Do not turn static-dxc back on |
| `dd61246` (kept) | `perf: speed up Windows image startup across shaders, decode, and prewarm` — 35 files: reveal skip of redundant `set_window_rect`/`Visible(true)`, wgpu instance flags strip `VALIDATION_INDIRECT_CALL` before `.with_env()`, media-load wake callback + dimension memo + first-upload policy, deferred sibling solo probe, scaling tier split + warm-up, `startup_prewarm` thread, direct `zune-jpeg`/`zune-png` decode via mmap + `prefetched_probe`, downscale-before-orientation | Commit-message measurements: visible and uncloaked startup **+14.3% .. +35.0%** on image files (small PNG −153.7 ms, 1080p JPEG −159.7 ms, 1080p WebP −165.2 ms, 4K PNG −81.6 ms, 24 MP JPEG −276.3 ms); `IsWindowVisible` check +2.0%..4.4%; no-file launch −15.3 ms. Contributions are listed in the table above and in §3.2–§3.4, §9.1 |
| `51cff7b` (kept) | `fix: keep long strip cache across floating round-trip` — suspend instead of clear every strip runtime cache, preserve placeholder, skip dimension prime (§6.15) | New test `long_strip_floating_roundtrip_preserves_cache_and_entry_placeholder` (`src/app/tests.rs:11077`); removed the redundant video/animation resume-map clearing helper |
| `b594648` (kept) | `fix: keep solo fullscreen state across floating detour` — `StripReturn`, `TitlebarToggleReturnMode`, `current_titlebar_return_mode`, `preserves_strip_return_on_fullscreen_toggle` (§12.1) | 4 tests added across `viewer_mode.rs` and `src/app/tests.rs` |
| `6587c8d` (kept) | `Release 0.5.9 with strip cache fixes` — Cargo.toml/Cargo.lock 0.5.8 → 0.5.9 plus the `CHANGELOG.md` `## [0.5.9]` section | Version bump only; the `v0.5.9` tag has not been created yet |

**Floating zoom test surface:** 38 `#[test]` in `src/app/floating_zoom.rs` (1 `#[ignore]` release benchmark over a synthetic 7968×5320 source), 2 in `src/windows_zoom_stage.rs`, 1 in `src/app/window/floating_zoom_driver.rs` (§12.9).

---

## 15. Third-party crate map

> Every crate declared in `Cargo.toml` at 0.5.9 — direct `[dependencies]` (50), Windows-only `[target.'cfg(windows)'.dependencies]` (4) and `[build-dependencies]` (1) — with its version requirement and what the code uses it for. Features are quoted exactly where they change what is compiled in; no crate here is optional unless marked.

### 15.1 UI, runtime, diagnostics (`[dependencies]`)

| Crate | Version / features | Role |
| --- | --- | --- |
| `eframe` | `0.37`, `default-features = false`, features `accesskit`, `clipboard`, `default_fonts`, `system_fonts`, `wayland`, `web_screen_reader`, `wgpu`, `x11` | Application shell, renderer integration, viewport commands (`src/app/bootstrap.rs`, `impl eframe::App` in `src/app/app_loop.rs`). `links` (webbrowser/url) is intentionally excluded |
| `winit` | `0.30` | Direct dep added by `27c36b3` to keep `winit/default` on now that eframe's defaults are off; same version eframe resolves |
| `egui` | `0.37` | Widgets, input, texture handles, geometry, custom title bar |
| `egui-wgpu` | `0.37` | egui `wgpu` renderer integration / `PaintCallback` (`src/wgpu_shaders/mod.rs`) |
| `egui_extras` | `0.37`, features `image`, `svg` | SVG/icon loaders for `egui::Image::include_image!` |
| `wgpu` | `30.0` (no features — in particular no `static-dxc`, §14.1) | GPU abstraction; DX12 on Windows, Vulkan only via an explicit `WGPU_BACKEND` |
| `tokio` | `1.48`, features `rt-multi-thread`, `sync`, `time` (no `net` since `27c36b3`) | Shared background runtime with OS-thread fallback (`src/async_runtime.rs`) |
| `tracing` | `0.1` | Structured diagnostics |
| `tracing-subscriber` | `0.3`, features `env-filter`, `fmt` | Runtime diagnostics subscriber (`src/app/runtime_diag.rs`) |
| `puffin` | `0.19` | Optional profiling scopes behind `RIV_PUFFIN` |
| `mimalloc` | `0.1`, **optional** via feature `mimalloc-allocator` | Optional global allocator (`GLOBAL_ALLOCATOR`, `src/main.rs`) |

### 15.2 Image, animation, resize, codec (`[dependencies]`)

| Crate | Version / features | Role |
| --- | --- | --- |
| `zune-image` | `0.5`, `default-features = false`, features `jpeg`, `png`, `bmp`, `psd`, `simd` | Hot-path static decode for `ZUNE_STATIC_EXTENSIONS` (`src/image_loader/constants.rs:34`); `webp` and `jpeg-xl` removed in `27c36b3` (§14.1) |
| `zune-core` | `0.5` | zune decoder options/colorspace types (`src/image_loader/zune.rs`) |
| `zune-jpeg` | `0.5` | Direct JPEG-to-RGBA fast path (`src/image_loader/zune.rs:157-197`, added in `dd61246`) and pure-Rust RAW embedded-preview decode |
| `zune-png` | `0.5` | Direct 8-bit PNG-to-RGBA fast path (`src/image_loader/zune.rs:199+`) and APNG frame iteration (`apng.rs`) |
| `image` | `0.25`, `default-features = false`, features `webp`, `ico`, `tiff` | Fallback decode, ico/tiff, icon decoding, resize fallback, static WebP fallback (`image-webp`), synthetic WebP test encoder |
| `webp-animation` | `0.10` | Animated WebP frame decode |
| `libwebp-sys2` | `0.2` | FFI to the C `libwebp` decoder; static WebP scaled during decode (`src/image_loader/webp_native.rs`) |
| `kamadak-exif` | `0.6` | Reads EXIF IFD1 thumbnails for the small-preview fast path (`src/image_loader/exif.rs`) |
| `turbojpeg` | `1.5`, **optional** via feature `turbojpeg` | `libjpeg-turbo` decoder with IDCT scaling (`src/image_loader/turbojpeg_decode.rs`); off by default (`--features turbojpeg`) |
| `imagesize` | `0.13` | Header-only dimension probing (`src/image_loader/probe.rs`) |
| `fast_image_resize` | `6.0` | Main CPU resampling path (`src/image_resize.rs`) |
| `memmap2` | `0.9` | Memory-mapped media reads (`MediaBytes` / `open_media_bytes`, `src/image_loader/reader.rs:51-77`) |
| `gif` | `0.14` | GIF frame decode |
| `gif-dispose` | `6.0` | GIF frame disposal |

### 15.3 Metadata codecs (`[dependencies]`)

| Crate | Version | Role |
| --- | --- | --- |
| `moxcms` | `0.8` | ICC profile → sRGB conversion (`src/image_metadata/icc.rs`, `apply.rs`, tests) |
| `quick-xml` | `0.37` | XMP XML parsing (`src/image_metadata/xmp.rs`) |
| `jumbf` | `0.7` | C2PA JUMBF parsing (`src/image_metadata/c2pa.rs`, `extract.rs`) |
| `ciborium` | `0.2` | C2PA CBOR parsing (`src/image_metadata/c2pa.rs`) |
| `flate2` | `1` | Deflate/zlib decompression in metadata extraction (`src/image_metadata/extract.rs`) and tests |

### 15.4 Video (`[dependencies]`)

| Crate | Version | Role |
| --- | --- | --- |
| `gstreamer` | `0.23` | Pipeline, URI (`gst::glib::filename_to_uri`), state changes, bus (against the bundled GStreamer 1.28.9 MSVC runtime) |
| `gstreamer-video` | `0.23` | Caps, colorimetry, frame metadata |
| `gstreamer-app` | `0.23` | `appsink` frame extraction |
| `bytes` | `1.7` | Shared frame pixel ownership (`VideoFrame.pixels: Bytes`) |
| `image-simd` | alias of package `wide` `0.7` | SIMD pixel math / limited-range expansion (`src/video_player/create.rs`, `limited_range.rs`) |

There is no `gstreamer-audio` dependency: audio is wired through `playbin`'s own audio bin (`autoaudiosink` plus a `volume` element), not the crate.

### 15.5 Concurrency, data structures, caching, OS (`[dependencies]`)

| Crate | Version / features | Role |
| --- | --- | --- |
| `rayon` | `1.10` | Parallel decode-adjacent work; the manga decode pool is a dedicated `ThreadPool` |
| `crossbeam-channel` | `0.5` | Worker/UI channels |
| `crossbeam-queue` | `0.3` | Bounded concurrent queues (`ArrayQueue` etc.) |
| `parking_lot` | `0.12` | Low-overhead `Mutex`/`RwLock` |
| `lru` | `0.12` | Directory lists, unpinned texture eviction, GPU bind-group cache, summary cache |
| `hashbrown` | `0.15` | Hot-path maps |
| `hdrhistogram` | `7.5` | Percentile metric windows (`src/perf_metrics.rs`) |
| `jwalk` | `0.8` | Fast directory walking (`src/image_loader/directory.rs`, `src/media_index.rs`) |
| `smallvec` | `1.13` | Stack-backed vectors in geometry code |
| `redb` | `2.6` | On-disk metadata cache (`metadata_cache.redb`) and folder-travel cache (`folder_travel_cache.redb`) |
| `moka` | `0.12`, feature `sync` | Weighted solo decoded-image cache (`src/app/mod.rs:1418-1424`) |
| `rstar` | `0.12` | R-tree viewport virtualization (`src/manga_spatial.rs`) |
| `interprocess` | `2.4` | Single-instance IPC (`src/single_instance.rs`); not Windows-only |
| `trash` | `5.2` | Recycle Bin deletion / undo restore (`src/app/platform.rs`, `src/app/ui/icons.rs`) |
| `directories` | `6.0` | `BaseDirs` for `%APPDATA%` / `%LOCALAPPDATA%` (`src/app_dirs.rs:3,27,38`) — a normal dependency, not a build dependency |

### 15.6 Windows integration (`[target.'cfg(windows)'.dependencies]`) and build (`[build-dependencies]`)

| Crate | Version / features | Role |
| --- | --- | --- |
| `winapi` | `0.3`, features `winuser`, `wingdi`, `dwmapi`, `libloaderapi`, `winreg`, `processenv`, `synchapi`, `handleapi`, `namedpipeapi`, `fileapi`, `winbase`, `errhandlingapi`, `winerror`, `minwinbase`, `shellscalingapi`, `shellapi`, `processthreadsapi` | Window state/style, DWM, icon resource extraction (`app_icon.rs`), environment/PATH, single-instance, subclassing, shell |
| `windows` | `0.62`, features `Win32_UI_Shell`, `Win32_UI_Shell_Common`, `Win32_UI_Shell_PropertiesSystem`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_System_Console`, `Win32_System_SystemInformation`, `Win32_System_Variant`, `Win32_Networking_WinHttp`, `Win32_Foundation`, `Win32_Graphics_Gdi`, `Win32_Graphics_Imaging`, `Win32_Graphics_Direct3D12`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common` | Shell/COM (shortcut resolve, shell properties, reveal), WIC/Imaging, WinHTTP update check/download, `GlobalMemoryStatusEx` memory guard, D3D12/DXGI, console/system info |
| `clipboard-win` | `5.4` | Windows file-list clipboard (CF_HDROP) cut/copy/paste (`src/app/files/clipboard.rs`) |
| `raw-window-handle` | `0.6` | `HasWindowHandle` HWND access, same version eframe/winit use (`src/app/decode.rs`) |
| `winres` (`[build-dependencies]`) | `0.1` | Embeds the Windows icon resource (`.ico` under resource id 1 that `src/app/ui/app_icon.rs` reads) and version metadata; `build.rs` also stamps the build commit and `riv_legacy_build` cfg (see `src/windows_env.rs`, `updater.rs`) |

Build-time notes: `build.rs` no longer copies `assets/config.ini` beside the exe or syncs AppData config at build time; `directories` is a normal dependency used by `src/app_dirs.rs`, not a build dependency. Stopping a running copy so the link can replace its exe also does not live in `build.rs`: a build script cannot tell `cargo test --release` from a final binary build (both arrive as `PROFILE=release`), so killing there murdered a running app during tests. `Stop-RunningApp` lives in the final-build scripts (`scripts/build-release.ps1`, `build-installers.ps1`) only.

---

## 16. Reading order

> How to read the tree, how tests are laid out and isolated, which repo helpers are opt-in or generated, and which release guards are enforced by CI.

1. `src/main.rs` → `src/app/mod.rs` (what exists) and `src/app/app_loop.rs` (what happens).
2. `src/app/media/load.rs` → `src/app/ui/texture.rs` → `src/app/ui/draw_image.rs` (one image).
3. `src/media_index.rs` → `src/app/navigation.rs` (neighbours).
4. `src/manga_loader/mod.rs` → `demand.rs` → `coordinator.rs` → `take.rs` (many images).
5. `src/app/manga/draw_item.rs` + `src/app/manga/demand.rs` (what the UI asks for).
6. `src/video_player/mod.rs` → `player_init.rs` → `player_frames.rs` (video), then `src/wgpu_shaders/mod.rs` → `scaling.rs` / `d3d_video.rs` (how a frame reaches the screen).
7. `src/config/mod.rs` → `src/settings_registry/mod.rs` (settings).
8. `src/updater.rs` → `src/app/update.rs` (auto-update) and `src/diag.rs` (when something freezes).

### 16.1 Tests, isolation, hooks and generated files

- **Tests:** inline `#[test]` modules live under `src/` — **986 `#[test]`**, **0 `#[tokio::test]`**, **12 `#[ignore]`** across **54 files**; no `tests/` or `crates/` directory exists; `benches/` is empty (no Criterion harness). Largest suites in §13.3. `cargo fmt --all -- --check`; `cargo clippy --all-targets` (152 pre-existing diagnostics across 10 files, so `.githooks/pre-commit` skips clippy on purpose); `cargo test`.
- **Test isolation (`src/app_dirs.rs`):** test builds resolve the config directory to a **per-process temp sandbox** (`#[cfg(test)]`), because `ImageViewer::default()` calls `Config::load()` and `Drop` saves the active preset back; keep that isolation so a test run never rewrites the live profile under `%APPDATA%\rust-image-viewer`.
- **Opt-in git hooks** (`git config core.hooksPath .githooks`): `.githooks/pre-commit` runs the fmt check (`RIV_SKIP_PRECOMMIT=1` skips it); `.githooks/prepare-commit-msg` and `.githooks/pre-push` block profile-directory path leaks in messages and tracked files; `.githooks/post-checkout` writes the machine-local shared-target / thin-release config (`riv.targetDir`, `riv.releaseLto`).
- **Generated — do not hand-edit:** `LICENSES/THIRD-PARTY.md` and the texts beside it. Regenerate via `generate-attribution.ps1` (the supported entry point: it wraps `cargo tribute` and appends the GStreamer runtime section; a bare `cargo tribute` leaves the manifest links wrong).
- **Live config:** `%APPDATA%\rust-image-viewer\presets\<name>.ini` plus `state.ini` (runtime state and active preset). `assets/presets/default.ini` must stay byte-identical to `render_preset("default", true, capture(&Config::default()))`, enforced by `default_asset_is_byte_identical_to_render` in `src/settings_registry/tests.rs`. `assets/config.ini` is a legacy-migration reference only (§12.3).
- **`CHANGELOG.md` CI contract:** `.github/workflows/deploy.yml`, `.github/workflows/manual-deploy.yml` and `.github/workflows/test-deploy.yml` require a column-0 `## [<ver>]` (or `## [v<ver>]`) heading matching `Cargo.toml`'s `version`, with a non-empty body before the next `## [`. Keep `### Added` / `### Changed` / `### Fixed` bullets concise and user-facing.
- **Format lists change together:** `SUPPORTED_IMAGE_EXTENSIONS` / `SUPPORTED_VIDEO_EXTENSIONS` (`src/image_loader/types.rs`), `RAW_IMAGE_EXTENSIONS` (`src/image_loader/constants.rs`) and the packager `file-associations` in `Cargo.toml` (also read by `file_association_groups` in `src/app/platform.rs`).
- **No path leaks:** never write an absolute user, home or drive-letter repo path in tracked files; use `<user>` or repo-relative paths.

### 16.2 Splitting history and mechanical rules

`src/app/` was carved out of a 34k-line `src/main.rs`; `manga_loader/`, `settings_registry/`, `video_player/`, `image_loader/`, `config/` and `metadata_cache/` were each one file before that. The mechanical rules that keep the result compiling, which a new module must follow:

- `app/`: the `ImageViewer` struct and everything that must see its private fields stay in `app/mod.rs`; a child declares methods as `impl ImageViewer` blocks and imports `crate::app::*`. Fields referenced across files are `pub(crate)`.
- Split modules: each file starts with `#![allow(unused_imports)]`, `use super::*;` (so `mod.rs` re-exports feed it) and the original crate-root `use` list; `mod.rs` only wires children and re-exports them with `#[allow(unused_imports)] pub(crate) use child::*;`.
- `include_bytes!` / `include_image!` / `include_str!` paths are relative to the *invoking file*; a moved item must repoint them (`../../assets/...`).
