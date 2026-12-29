<p align="center">
  <img src="assets/icon.png" width="112" height="112" alt="Rust Image Viewer icon — fast borderless Windows image and video viewer" />
</p>

<h1 align="center">Rust Image Viewer — Fast Borderless Image &amp; Video Viewer for Windows 10 &amp; 11</h1>

<p align="center">
  <b>A lightweight, open-source Windows Photos alternative built in native Rust. Open media instantly, browse huge folders without lag, and switch between a floating preview, continuous Long Strip, and Masonry gallery grid.</b>
</p>

<p align="center">
  Free Windows 10/11 viewer for photos, GIF, WebP, APNG, PSD, camera RAW, and video —<br/>
  with smooth scroll zoom, hardware-accelerated playback, and a built-in Stash organizer.
</p>

<p align="center">
  <a href="https://github.com/cosmokud/rust-image-viewer/releases/latest"><img alt="Latest Rust Image Viewer Windows release" src="https://img.shields.io/github/v/release/cosmokud/rust-image-viewer?style=for-the-badge&color=c2362b" /></a>
  <img alt="Built with Rust 1.99+" src="https://img.shields.io/badge/Rust-1.99%2B-orange?style=for-the-badge&logo=rust" />
  <img alt="Supported on Windows 10 and Windows 11" src="https://img.shields.io/badge/Platform-Windows%2010%2F11-blue?style=for-the-badge&logo=windows" />
  <a href="LICENSE"><img alt="MIT Open Source License" src="https://img.shields.io/badge/license-MIT-111111?style=for-the-badge" /></a>
</p>

<p align="center">
  <a href="#overview">Overview</a> ·
  <a href="#features">Features</a> ·
  <a href="#supported-formats">Formats</a> ·
  <a href="#download-and-installation">Download</a> ·
  <a href="#how-to-use">Usage</a> ·
  <a href="#keyboard-shortcuts">Shortcuts</a> ·
  <a href="#configuration-and-settings">Configuration</a> ·
  <a href="#diagnostics">Diagnostics</a> ·
  <a href="#troubleshooting">Troubleshooting</a> ·
  <a href="#frequently-asked-questions">FAQ</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#license-and-attribution">License</a>
</p>

<p align="center">
  <a href="docs/configuration.md">Configuration Guide</a> ·
  <a href="docs/shortcuts.md">Shortcuts</a> ·
  <a href="docs/diagnostics.md">Diagnostics</a> ·
  <a href="docs/troubleshooting.md">Troubleshooting</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="PRIVACY.md">Privacy</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="CODE_OF_CONDUCT.md">Code of Conduct</a> ·
  <a href="LICENSES/THIRD-PARTY.md">Third-Party Licenses</a> ·
  <a href="ARCHITECTURE.md">Architecture</a> ·
  <a href="GLOSSARY.md">Glossary</a> ·
  <a href="TODO.md">TODO &amp; known limits</a>
</p>

---

## Overview

**Rust Image Viewer** is a fast, lightweight, borderless image and video viewer for Windows 10 and Windows 11. It replaces the default Windows Photos app without cloud sync, telemetry, or slow cold starts: files open immediately, the parent folder is indexed in the background so previous/next navigation is instant, and directories with thousands of mixed images, animated GIFs, WebPs, and videos keep scrolling smoothly.

It is not a photo editor or a media cataloger. It focuses on speed and viewing ergonomics — a floating preview, distraction-free fullscreen, **Long Strip** (continuous vertical scroll for sequences and multi-page sets), **Masonry** (multi-column gallery for large folders), and a separate **Stash** window for collecting files across folders.

### Demos

- **Borderless floating window & smooth scroll zoom** — [floating.webm](https://github.com/user-attachments/assets/09a10ba9-53e3-4eea-a79a-323ec6b11ffb)
- **Masonry multi-column grid for large folders** — [masonry.webm](https://github.com/user-attachments/assets/2886cffc-f607-4beb-a39e-292abf2bc448)
- **Long Strip continuous vertical scroll** — [longstrip.webm](https://github.com/user-attachments/assets/edbc6b3f-3846-4250-be26-a64f76a02a53)
- **Instant borderless-to-fullscreen transitions** — [transition.webm](https://github.com/user-attachments/assets/6ee089e0-99e9-44cb-828a-4fb7b0c8eea8)

---

## Features

- **Borderless floating window:** frameless window with a custom title bar, auto-hiding controls, smooth fullscreen and maximize transitions, native Windows dragging, and per-monitor DPI scaling.
- **Smooth scroll zoom:** zoom, rotation, flip, and filtering run on the GPU through a WGSL shader, with a layered zoom stage that avoids flicker and passes every click, drag, and shortcut back cleanly.
- **Hardware-accelerated video:** GStreamer playback with D3D12 and D3D11 hardware decoding, automatic fallback to software if a hardware decoder stalls, and embedded or external subtitle and audio track selection.
- **Animated media everywhere:** animated GIF, animated WebP, animated PNG (APNG), and video play next to static photos in floating, solo fullscreen, Long Strip, and Masonry. A playing tile keeps playing when opened in solo and upgrades to full resolution without restarting.
- **Long Strip and Masonry:** continuous vertical scroll for image sequences and multi-page sets, and a dense multi-column grid for large folders. Only visible items decode, nearby items are prepared as you scroll, and tiles sharpen once scrolling stops. The Masonry warmup can be minimized (it keeps running) or closed to continue in Gallery with progress kept.
- **Instant large-folder navigation:** natural filename sorting, background folder indexing, single-instance window reuse, drag-and-drop loading, and a persistent metadata cache that speeds up repeat visits.
- **Stash organizer:** a standalone gallery window to mark, collect, filter, preview, and organize files across multiple folders, with drag-and-drop, badges, and a file details inspector.
- **Undo and redo file actions:** `Ctrl+Z` / `Ctrl+Y` undo and redo Recycle Bin deletions, file renames, and Stash changes behind detached confirmation dialogs that verify the file is still restorable.
- **Copy from the title bar:** right-click the file name, a metadata segment, or a breadcrumb folder to copy the selection, name, or whole path, or to open its folder. `copy_path_separator` picks `/` or `\`.
- **Searchable Settings and plain `.ini` presets:** manage live presets, reset individual options to defaults, or hand-edit readable preset files.
- **Optional update check:** one small request at launch and then every `update_check_interval_hours` (1 hour to 30 days, default 6 hours; a relaunch inside the interval asks nothing). A newer release only adds a chip to the title bar, and nothing is downloaded until you click it; **Check now** in Settings asks immediately. Installing restarts the viewer on the file you had open.
- **Very large photos:** stills up to a configurable 256 MP open in full quality. The **Decode limits** card in Settings bounds how many oversized images decode at once and refuses any that would not fit in free memory.
- **Image metadata:** EXIF orientation is applied automatically; optional IPTC, XMP crop/tonal adjustments, ICC-to-sRGB, C2PA, and MakerNotes toggles live in Settings → Image. **View Metadata** in the file menu shows every tag the current toggles read.
- **Portable and installer builds:** standard AVX2 (`x86-64-v3`) builds for modern PCs and SSE4.2 (`-legacy`) builds for older CPUs, as standalone portable `.exe` files or installers with GStreamer bundled.

---

## Supported Formats

File types are detected by extension, and every supported image, video, and camera RAW file in a folder is indexed into one list for previous/next browsing.

### Images

| Format | Extensions | Notes |
| ------ | ---------- | ----- |
| JPEG | `.jpg`, `.jpeg` | Standard and high-resolution photos |
| PNG | `.png` | Lossless and transparent graphics; animated APNG playback |
| WebP | `.webp` | Static and animated playback |
| GIF | `.gif` | Static and animated playback |
| PSD | `.psd` | Adobe Photoshop documents |
| TIFF | `.tiff`, `.tif` | High-bit-depth raster images |
| BMP | `.bmp` | Uncompressed Windows bitmaps |
| ICO | `.ico` | Windows icon files |
| Camera RAW | `.3fr`, `.ari`, `.arq`, `.arw`, `.bay`, `.cap`, `.cr2`, `.cr3`, `.crw`, `.dcr`, `.dcs`, `.dng`, `.drf`, `.eip`, `.erf`, `.fff`, `.iiq`, `.k25`, `.kdc`, `.mdc`, `.mef`, `.mos`, `.mrw`, `.nef`, `.nrw`, `.obm`, `.orf`, `.pef`, `.ptx`, `.pxn`, `.r3d`, `.raf`, `.raw`, `.rw2`, `.rwl`, `.rwz`, `.sr2`, `.srf`, `.srw`, `.x3f` | Decoded through Windows WIC — needs a system RAW codec (see below) |

**RAW prerequisite:** RAW pixels come from Windows system codecs, not a bundled decoder. Install the free [**Microsoft Raw Image Extension**](https://apps.microsoft.com/detail/9nctdw2w1bh8?hl=en-US&gl=ID) from the Microsoft Store (or your camera maker's WIC codec) for the formats you shoot. Without a codec, an embedded JPEG preview may still show in grids, but the full-resolution image cannot be decoded.

### Videos and subtitles

Video playback is powered by **GStreamer** and supports **`.mp4`**, **`.mkv`** (Matroska), **`.webm`**, **`.avi`**, **`.mov`** (QuickTime), **`.wmv`**, **`.flv`**, **`.m4v`**, **`.3gp`**, and **`.ogv`**. Embedded subtitle tracks are listed alongside external sidecar subtitles next to the video: **`.srt`**, **`.ass`**, **`.ssa`**, and **`.vtt`**.

Other formats such as JPEG XL, AVIF, HEIC, EXR, QOI, TGA, DDS, HDR, and SVG-as-image are not supported; [TODO.md](TODO.md) tracks current engineering gaps and unsupported formats.

---

## Download and Installation

Download the latest Windows installer or portable `.exe` from the [GitHub Releases](https://github.com/cosmokud/rust-image-viewer/releases/latest) page. No Rust toolchain is required.

| Build | CPU | Compatible processors | Downloads |
| ----- | --- | --------------------- | --------- |
| **Standard** | AVX2 (`x86-64-v3`) | Intel 4th Gen+ (2013+), AMD Ryzen+ (all Windows 11 PCs) | `*-setup.exe` (bundled GStreamer), `*-setup-no-gstreamer.exe`, `rust-image-viewer.exe` (portable) |
| **Legacy** | SSE4.2 (`x86-64-v2`) | Older CPUs without AVX2 (Intel 1st–3rd Gen, AMD FX) | `*-setup-legacy.exe` (bundled GStreamer), `*-setup-legacy-no-gstreamer.exe`, `rust-image-viewer-legacy.exe` (portable) |

1. Open the [Latest Releases](https://github.com/cosmokud/rust-image-viewer/releases/latest) page.
2. Download the Standard or Legacy build matching your CPU.
3. Run the installer, or place the portable `.exe` in any folder and set it via Windows **Open with** / **Default apps**.

**For video out of the box**, choose the bundled `*-setup.exe` installer. If you use the portable executable or a `-no-gstreamer` installer, install the 64-bit MSVC runtime from [gstreamer.freedesktop.org/download](https://gstreamer.freedesktop.org/download/). Hardware decoding via D3D12 is detected automatically and falls back to D3D11 or software when drivers or runtimes are unavailable.

### Bypassing the SmartScreen warning

Because Rust Image Viewer is built by an independent solo developer without a paid code-signing certificate, Windows Defender SmartScreen may show *"Windows protected your PC"* on first launch. This is standard Mark-of-the-Web behavior for unsigned open-source Windows binaries.

1. Right-click the downloaded `.exe` → **Properties**.
2. On the **General** tab, find **Security** at the bottom and check **Unblock**.
3. Click **Apply** and **OK**, then run the installer or portable executable normally.

---

## How to Use

```bash
rust-image-viewer.exe path\to\image.jpg
rust-image-viewer.exe path\to\video.mp4
```

Opening a supported file automatically indexes its parent folder for instant previous/next navigation. Launching `rust-image-viewer.exe` without arguments opens an empty borderless window that accepts drag-and-drop.

### Viewing modes

- **Floating mode** — borderless, resizable single-item window for quick previews and reference viewing.
- **Solo fullscreen** — distraction-free single image or video view.
- **Long Strip** — continuous vertical scroll through the folder for sequential frames, reference sheets, and multi-page sets.
- **Masonry** — multi-column responsive gallery grid for scanning dense folders.
- **Stash** — standalone gallery window for reviewing, filtering, and organizing marked files collected across folders.

Switch between Long Strip and Masonry with the mode buttons in the bottom-right corner while in fullscreen.

### Mouse and file controls

- **Left-click drag:** pan the current image or view.
- **Right-click a side zone or black bar:** previous or next file.
- **Middle-click:** start freehand autoscroll.
- **Space:** in solo fullscreen, play/pause a video or animated image; otherwise mark the hovered item for Stash. **Ctrl+left-click** marks or unmarks the hovered item.
- **Right-click an item (Long Strip / Masonry):** open it directly in solo fullscreen.
- **Context and Stash menus:** reveal the file in Explorer, open it in its default app, or use Windows **Open with**.
- **`Ctrl+Z` / `Ctrl+Y`:** undo and redo Recycle Bin deletes, renames, and Stash changes through confirmation dialogs.

---

## Keyboard Shortcuts

Bindings are context-aware across Floating, Solo Fullscreen, Long Strip, Masonry, and Stash, and every binding can be customized in Settings → Shortcuts (including capture-by-pressing) or in the preset file. See the complete default keymap in **[docs/shortcuts.md](docs/shortcuts.md)**.

## Configuration and Settings

Preferences and presets are stored in `%APPDATA%\rust-image-viewer\presets\<name>.ini` as plain `.ini` files and can also be edited in the searchable Settings window. See **[docs/configuration.md](docs/configuration.md)** for every option, default value, and performance tuning parameter.

## Diagnostics

Enable `show_fps = true` under `[Performance]` in your active preset to show the real-time diagnostics overlay with render FPS, decode path, cache statistics, and layout timings. See **[docs/diagnostics.md](docs/diagnostics.md)** for every metric, diagnostic log switch, and the headless probe flags.

## Troubleshooting

Fixing GStreamer playback, resetting presets, clearing caches, reading crash logs, or solving MSVC build errors is covered in the **[docs/troubleshooting.md](docs/troubleshooting.md)** guide.

---

## Updates

Rust Image Viewer checks the newest GitHub release's `version.txt` at launch and every `update_check_interval_hours` hours (default 6, allowed 1–720). Disable it with `check_for_updates = false`, or ask right away with **Check now** in Settings → General → Updates. The last check time is stored in `state.ini`, so relaunching inside the interval sends no request. When a newer release exists, a chip appears beside the title-bar buttons: clicking it offers the installer matching this copy (AVX2 or legacy, with or without bundled GStreamer) or opens the release page. Nothing is downloaded until then. Updating restarts the viewer on the file that was on screen; layout, zoom, and folder position start fresh from your settings.

---

## Frequently Asked Questions

### Is Rust Image Viewer a good replacement for Windows Photos?

Yes, if you want a faster, offline-first alternative to Windows 10/11 Photos without telemetry, slow cold starts, or lag in large folders. It opens mixed image, GIF, WebP, PSD, RAW, and video folders in one window.

### How does it stay smooth in folders with thousands of items?

The folder is indexed and sorted once in the background, memory and GPU budgets are bounded, and Long Strip and Masonry decode what is on screen while preparing nearby items as you scroll. Persistent metadata and folder-position caches speed up repeat visits.

### Does it support PSD, animated GIF/WebP/PNG (APNG), and camera RAW?

Yes. Static images (`.jpg`, `.png`, `.bmp`, `.ico`, `.tiff`, `.psd`) and animated `.gif`, `.webp`, and `.png` render natively; camera RAW opens with the Microsoft Raw Image Extension installed. Every release also includes portable executables: `rust-image-viewer.exe` (AVX2) and `rust-image-viewer-legacy.exe` (SSE4.2).

---

## Build from Source

### Prerequisites

- Windows 10 or Windows 11 (64-bit)
- **Rust 1.99+** (`rustup` / `cargo`)
- **Visual Studio Build Tools** (MSVC / C++ desktop workload)
- **GStreamer 1.28.9 (64-bit MSVC)** runtime and development packages — the version CI builds against and the release binaries ship with

### Compile a release binary

```bash
git clone https://github.com/cosmokud/rust-image-viewer.git
cd rust-image-viewer
cargo build --release
```

If `pkg-config` does not detect GStreamer automatically, point `PKG_CONFIG_PATH` at its `pkgconfig` folder before building:

```powershell
$env:PKG_CONFIG_PATH = "C:\Program Files\gstreamer\1.0\msvc_x86_64\lib\pkgconfig"
```

The executable is written to `target\release\rust-image-viewer.exe`.

Optional Cargo features (off by default):

- `--features turbojpeg` — use the `libjpeg-turbo` JPEG decoder; otherwise JPEGs decode through `zune-image`.
- `--features mimalloc-allocator` — use the mimalloc allocator instead of the system allocator.

See **[CONTRIBUTING.md](CONTRIBUTING.md)** for the development workflow: build and run commands, `cargo fmt`, `cargo clippy`, tests, and git hooks.

---

## Documentation and Project

- **Guides:** [Configuration](docs/configuration.md) (presets and every setting) · [Shortcuts](docs/shortcuts.md) (defaults and capture) · [Diagnostics](docs/diagnostics.md) (overlay, logs, probes) · [Troubleshooting](docs/troubleshooting.md) (common fixes).
- **Project:** [Contributing](CONTRIBUTING.md) (build, run, format, lint, test, hooks) · [Changelog](CHANGELOG.md) · [Privacy](PRIVACY.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Third-Party Licenses](LICENSES/THIRD-PARTY.md).
- **Design and limits:** [Architecture](ARCHITECTURE.md) · [Glossary](GLOSSARY.md) · [TODO](TODO.md) — engineering gaps, known issues, and formats that are not supported yet.

---

## License and Attribution

Released under the **MIT License**. See [LICENSE](LICENSE) for full terms.

Rust Image Viewer builds on open-source Rust crates, GUI libraries, image decoders, and GStreamer bindings. Everything third-party lives under [`LICENSES/`](LICENSES): [`LICENSES/THIRD-PARTY.md`](LICENSES/THIRD-PARTY.md) lists attributions and copyright notices, the SPDX texts sit beside it, dependency NOTICE files are in `LICENSES/notices/`, and the bundled GStreamer runtime's LGPL text is in `LICENSES/extra/`. The texts and manifest are generated with `generate-attribution.ps1`.

---

<h2 align="center">Part of the Rust Windows Series</h2>

<div align="center">
<table>
  <tr>
    <td align="center" width="130"><a href="https://github.com/cosmokud/rust-bg-muter"><img src="assets/series/rust-bg-muter.svg" width="56" height="56" alt="Rust Background Muter — Windows Utility" /></a><br/><sub><b>Background Muter</b></sub></td>
    <td align="center" width="130"><a href="https://github.com/cosmokud/rust-image-viewer"><img src="assets/series/rust-image-viewer.svg" width="56" height="56" alt="Rust Image Viewer — Fast Borderless Media Viewer" /></a><br/><sub><b>Image Viewer</b></sub></td>
    <td align="center" width="130"><a href="https://github.com/cosmokud/rust-hover-preview"><img src="assets/series/rust-hover-preview.svg" width="56" height="56" alt="Rust Hover Preview — Quick Windows Preview Tool" /></a><br/><sub><b>Hover Preview</b></sub></td>
    <td align="center" width="130"><a href="https://github.com/cosmokud/rust-win-cleaner"><img src="assets/series/rust-win-cleaner.svg" width="56" height="56" alt="Rust Win Cleaner — Lightweight Windows Cleaner" /></a><br/><sub><b>Win Cleaner</b></sub></td>
  </tr>
</table>
</div>
