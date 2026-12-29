# AGENTS.md

## What this is

Windows 10/11 image and video viewer in Rust: one window opens a file fast, steps to its neighbours, browses folders in fullscreen Long Strip and Masonry layouts, and plays video through GStreamer.

- **Stack:** Windows-first Rust 2021 (`rust-version = "1.99"`), single bin `rust-image-viewer` at `src/main.rs` (no `[workspace]`, no `[lib]`), `eframe`/`egui`/`egui-wgpu` 0.37, `wgpu` 30.0, `winit` 0.30, `gstreamer` 0.23, `zune-image`/`libwebp-sys2`/`redb`/`rstar`. `[features]` default is empty: `turbojpeg` and `mimalloc-allocator` are optional and off in default/CI builds; JPEG XL was removed in `27c36b3`. `README.md` and `docs/` are the user's side; `GLOSSARY.md` and `ARCHITECTURE.md` are the engineering side.

## Where to start

1. **[GLOSSARY.md](GLOSSARY.md) first.** It is the handoff vocabulary: the terms agents get wrong, the mode and window model, config keys and defaults, the module map, and invariants/traps. Use it to find the right words and the right files fast.
2. **[ARCHITECTURE.md](ARCHITECTURE.md) for detail.** It is the engineering handoff: design goals, the codebase map (§2), the request lifetime (§3–§5), one chapter per subsystem with the why and the order, and the reading order (§16). Each glossary entry names the section to read; read only the section your change touches.
3. **User-visible settings, shortcuts, diagnostics, troubleshooting:** `docs/configuration.md`, `docs/shortcuts.md`, `docs/diagnostics.md`, `docs/troubleshooting.md`; `README.md` is the user-facing overview.
4. **The code is the final answer.** Neither document substitutes for reading the code before changing behaviour. When a change alters a default, preset key, shortcut, CLI flag, env var, format list, or module boundary, update the matching `GLOSSARY.md` entry, `ARCHITECTURE.md` section and any affected `docs/` page in the same change.

## Repo rules & commands

- **Build & verify:** `cargo build --release` needs the GStreamer 64-bit MSVC runtime and development package (set `PKG_CONFIG_PATH` to its `lib\pkgconfig` when `pkg-config` does not find it); `.cargo/config.toml` compiles for `-C target-cpu=x86-64-v3`, which the legacy installer build overrides via `RUSTFLAGS`. Checks: `cargo fmt --all -- --check`; `cargo clippy --all-targets` (the tree carries 152 pre-existing clippy diagnostics across 10 files, so `.githooks/pre-commit` skips clippy on purpose); `cargo test` (inline `#[test]` modules under `src/`; no `tests/` or `crates/` directory exists).
- **Tests never touch the live profile:** test builds resolve the config directory to a per-process temp sandbox (`src/app_dirs.rs`), because `ImageViewer::default()` calls `Config::load()` and `Drop` saves the active preset back; keep that isolation.
- **Opt-in hooks:** `git config core.hooksPath .githooks`. `.githooks/pre-commit` runs the fmt check (`RIV_SKIP_PRECOMMIT=1` skips it); `.githooks/prepare-commit-msg` and `.githooks/pre-push` block profile-directory path leaks in messages and tracked files; `.githooks/post-checkout` writes the machine-local shared-target / thin-release config (`riv.targetDir`, `riv.releaseLto`).
- **Format lists:** `SUPPORTED_IMAGE_EXTENSIONS` / `SUPPORTED_VIDEO_EXTENSIONS` (`src/image_loader/types.rs`), `RAW_IMAGE_EXTENSIONS` (`src/image_loader/constants.rs`) and the packager `file-associations` in `Cargo.toml` (also read by `file_association_groups` in `src/app/platform.rs`) must change together.
- **No path leaks:** never write an absolute user, home or drive-letter repo path in tracked files (code, comments, tests, fixtures, docs, commit messages); use `<user>` or repo-relative paths.
- **Generated — do not hand-edit:** `LICENSES/THIRD-PARTY.md` and the texts beside it. Regenerate via `generate-attribution.ps1` (the supported entry point: it wraps `cargo tribute` and appends the GStreamer runtime section; a bare `cargo tribute` leaves the manifest links wrong).
- **Live config:** `%APPDATA%\rust-image-viewer\presets\<name>.ini` plus `state.ini` (runtime state and active preset). `assets/presets/default.ini` must stay byte-identical to `render_preset("default", true, capture(&Config::default()))` — enforced by `default_asset_is_byte_identical_to_render` in `src/settings_registry/tests.rs`. `assets/config.ini` is a legacy-migration reference only.
- **`CHANGELOG.md` CI contract:** `.github/workflows/deploy.yml`, `.github/workflows/manual-deploy.yml` and `.github/workflows/test-deploy.yml` require a column-0 `## [<ver>]` (or `## [v<ver>]`) heading matching `Cargo.toml`'s `version`, with a non-empty body before the next `## [`. Keep `### Added` / `### Changed` / `### Fixed` bullets concise and user-facing.
