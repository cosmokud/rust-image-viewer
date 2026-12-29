# Diagnostics

## FPS and metrics overlay

Turn the overlay on with `show_fps = true` under `[Performance]` in the active preset `%APPDATA%\rust-image-viewer\presets\<name>.ini` (or in Settings → Performance → Overlay). `show_fps_update_interval_ms` controls how often values refresh (default `500`, range `50`–`10000`). The overlay sits in the top-right corner and moves below the top controls while they are visible.

It is a single line built from the fields below. Fields marked "once non-zero" are omitted until their counter starts moving. Rows labelled "Long Strip / Masonry" appear in every strip layout, including Gallery; rows labelled "Masonry only" cover Masonry and Gallery.

| Label | Meaning |
| ----- | ------- |
| `FPS` | `{n} FPS  ({x} ms)` — smoothed render FPS (EMA α = 0.10) and the last active frame time; `0 FPS  (idle)` when no active frame has rendered. With `vsync = true`, FPS is held to the display refresh/hint cadence instead of counting extra egui callbacks inside one swap. The readout resets to idle after 350 ms with no active frame. |
| `DEC` | `DEC {mode} (hw:{on\|off})` — active video decode path: `SW` (software, or hardware unavailable), `HW+D3D12`, `HW` (hardware preferred, D3D12 off), or `AUTO`; `hw:on` or `hw:off` says whether hardware decode is available. |
| `TTV p50/p95` | Long Strip / Masonry only: `TTV p50/p95 {p50}/{p95} ms (n={samples})` — time-to-visible median/p95 for multi-item media, with the sample count (up to 240 recent samples). |
| `U` / `L` / `D` / `V` | Long Strip / Masonry only: `U{limit} L{loads}/{peak} D{decoded}/{peak} V{visible}/{peak}` — upload batch limit; pending load requests now/peak; pending decoded images now/peak; visible items now/peak. Peaks reset when the mode is entered. |
| `SQ` | Long Strip / Masonry only: `SQ {queued}/{dropped}/{rekeyed}` — decodes queued right now, entries dropped by a demotion/drop pass since the queue was created, and entries whose priority was rewritten (re-keyed) by the screen policy. A rising drop count during a fast fling is the feature working. |
| `IDX` | `IDX H{hits} M{misses}` — directory-index cache hits/misses. |
| `DC` | `DC H{hits} M{misses}` — decoded-image cache hits/misses (shown once non-zero). |
| `MC` | `MC D{hits}/{misses} E{expired} V{evicted} X{write_drops}` — metadata-cache dimension hits/misses, expired entries, evicted entries, and write drops (writes dropped because the bounded write queue was full; recomputed on the next miss). Shown once any of the five is non-zero. |
| `p95` suffix | A bare ` p95:{x}ms` appended after the cache fields is the p95 media-index lookup latency. |
| `UP p95` | Long Strip / Masonry: upload pass p95 in ms. |
| `QW p95` | Long Strip / Masonry: decode queue-wait p95 in ms. |
| `DEC p95` | Long Strip / Masonry: decode worker p95 in ms (separate from the `DEC` path label above). |
| `RSZ p95` | Long Strip / Masonry: decode resize p95 in ms. |
| `UTX p95` | Long Strip / Masonry: texture-upload p95 in ms. |
| `LY p95` | Long Strip / Masonry: Masonry layout rebuild p95 in ms. |
| `SI p95` | Long Strip / Masonry: Masonry spatial-index rebuild p95 in ms. |
| `VQ p95` | Long Strip / Masonry: visible-query p95 in ms. |
| `UTot` | Long Strip / Masonry: total uploaded textures (shown once non-zero). |
| `VQ R/L` | Long Strip / Masonry: visible queries served by R-tree vs linear index (shown once non-zero). |
| `DQ` | Masonry only: `DQ {n}` — pending dimension updates. |
| `DM` | Masonry only: `DM {n}` — decoded-mailbox length. |
| `DQ V/I/D` | Masonry only: dimension commits from visible / idle / deferred passes (shown once non-zero). |
| `DMdrop` | Masonry only: dropped decoded-mailbox entries (shown once non-zero). |
| `RR` | Long Strip / Masonry: retry requests enqueued/rejected (shown once non-zero). |
| `TS L/M/H` | Long Strip / Masonry: low/mid/high target-side distribution (shown once non-zero). |
| `NavDQ` / `NavLL` | Long Strip / Masonry: deferred navigation upgrades / low-LOD navigation retries (shown once non-zero). |

In Long Strip and Masonry, `L`, `D`, and `V` are current/peak pairs, so `L3/64` means three pending right now and a peak of 64 since the mode was entered.

## Logs and environment variables

### `env.local`

Put `KEY=VALUE` lines in an `env.local` file beside the executable (the working directory is checked as a fallback). One entry per line; `#` and `;` lines are comments, blank lines are skipped, CRLF is tolerated, a leading `export ` and one pair of surrounding quotes are optional, and duplicates resolve to the last value. Only `RIV_*` keys are read. Process environment variables win over `env.local`, and the file is resolved once per process, so restart after editing it.

- `RIV_DIAG=1` or `RIV_MANGA_TRACE=1`: enable the diagnostic log. `RIV_MANGA_TRACE` uses the same sink and also records Long Strip/Masonry heal-rule lines.
- `RIV_DIAG_DIR`: log directory. Relative paths resolve against the executable's directory; the default is `%TEMP%\rust-image-viewer`.
- `RIV_DIAG_FRAME_MS`: slow-frame threshold in milliseconds (default `16`).
- `RIV_DIAG_HANG_MS`: watchdog stall threshold in milliseconds (default `2000`).
- `RIV_LOG`: tracing filter; falls back to `RUST_LOG`, then `warn`. Tracing output goes to stdout/stderr only, not the diagnostic log.
- `RIV_PUFFIN`: enables puffin profiling scopes when set.

The diagnostic log is `diag-<pid>-<unix_ts>.log` in the log directory, flushed per line, capped at 32 MiB per file, and only the 3 newest files are kept. `--probe-video`, `--probe-gpu`, and `--probe-gpu-play` append their reports to this log and turn the sink on by themselves. The transition trace (`RIV_FS_TRACE`) and zoom trace (`RIV_ZOOM_TRACE`) hold rectangles, counters, and phase names only, never file paths or names.

### Process environment only

These switches are read from the process environment only and are ignored in `env.local`:

- `RIV_FS_TRACE`: any non-empty value other than `0` writes the fullscreen/maximize transition trace to `<exe dir>\.tmp\fs-trace\state.log`.
- `RIV_ZOOM_TRACE`: same for the floating zoom stage trace in `<exe dir>\.tmp\zoom-trace\state.log`.
- `RIV_FS_AUTOTOGGLE`: diagnostic driver that enters fullscreen one second after launch, leaves at the 3-second mark (two seconds later), and exits the process at 6 seconds; pair it with `RIV_FS_TRACE` to trace one full toggle.
- `RIV_FS_FILL_TEST`: paints the transition fill magenta so a filled frame can be told from the desktop showing through.
- `RUST_LOG`: tracing filter used when `RIV_LOG` is unset.

## Probe modes

- `--probe-video <path>...`: headless video probe. Runs the app's own GStreamer init, dimension probe, first-frame extraction, and playback pipeline for each path, and writes the report to the diagnostic log. Exits with `0` only when every file decoded.
- `--probe-gpu <path|folder>...`: headless GPU load probe. Keeps a `wgpu` device alive (DX12 by default) and runs the dimension probes, first-frame thumbnail decode, and mipmapped tile texture allocation for each file, then reports the step that lost the device with DXGI's removal reason and VRAM numbers. Folders expand to their media files, sorted.
- `--probe-gpu-play <path>...`: playback half of the GPU probe. Runs the real zero-copy path (bounded to 4096 px per side) and pulls frames for a few seconds per file.
- Probe settings, also read through `env.local`: `RIV_GPU_PROBE_BACKEND` (`dx12` default, or `vulkan`), `RIV_GPU_PROBE_OUTPUT_SIDE` (`native` for no bound, or a pixel side), and `RIV_GPU_PROBE_THREADS` (1–32, default 1).

## Crash and GPU device-loss logs

- `%TEMP%\rust-image-viewer\panic.log`: written on a panic and overwritten each time. Contains timestamp, thread name, source location, panic payload, and backtrace.
- `%TEMP%\rust-image-viewer\device-loss.log`: written when `wgpu` loses the device (or hits an out-of-memory error), even when diagnostics are off. The line carries wgpu's reason plus DXGI's removal reason and local/non-local VRAM usage when available. The viewer then closes in an orderly way instead of crashing on the next upload.

Both files are always-on safety nets; no `RIV_DIAG` setting is needed to produce them.
