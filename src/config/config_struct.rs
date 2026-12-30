//! The `Config` struct: every persisted field (settings + `state.ini` runtime state).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// App configuration backed by the active preset plus runtime state from `state.ini`.
pub struct Config {
    pub action_bindings: HashMap<Action, Vec<InputBinding>>,
    /// Top controls/title-bar auto-hide delay in seconds (0.1-10.0, default 0.5).
    pub controls_hide_delay: f32,
    /// Bottom overlays (video controls, strip toggle, zoom HUD) auto-hide delay in seconds (0.1-10.0, default 0.5).
    pub bottom_overlay_hide_delay: f32,
    /// Idle seconds before the cursor auto-hides (0.0-60.0, default 3.0); `0` disables. Visible UI keeps it shown.
    pub cursor_idle_hide_delay: f32,
    /// Max seconds between clicks for double/triple-click detection (0.1-1.2, default 0.5).
    pub double_click_grace_period: f64,
    pub show_fps: bool,
    /// FPS overlay refresh interval in ms (50-10000, default 500).
    pub show_fps_update_interval_ms: u64,
    /// Floating-window edge resize hit area in pixels (2-20, default 6).
    pub resize_border_size: f32,
    pub theme: UiTheme,
    pub background_rgb: [u8; 3],
    pub marked_file_border_rgb: [u8; 3],
    /// `Borderless` covers the taskbar; `Windowed` stops at the work area above a non-auto-hide taskbar.
    pub fullscreen_mode: FullscreenMode,
    pub fullscreen_reset_fit_on_mode_switch: bool,
    pub manga_long_strip_reset_fit_on_fullscreen_exit: bool,
    pub fullscreen_remember_view_state_in_ram: bool,
    pub fullscreen_native_window_transition: bool,
    pub maximize_to_borderless_fullscreen: bool,
    /// Keep floating-window position across next/previous; cap growth at the first file's or last manual size.
    pub floating_mode_remember_position: bool,
    pub confirm_delete_to_recycle_bin: bool,
    pub auto_unmark_after_paste: bool,
    // Per-mode mark: shortcut key + held primary-click modifier; `None` = unbound.
    pub mark_file: Option<ShortcutKey>,
    pub toggle_mark_file: Option<ShortcutModifier>,
    pub manga_mark_file: Option<ShortcutKey>,
    pub manga_toggle_mark_file: Option<ShortcutModifier>,
    pub masonry_mark_file: Option<ShortcutKey>,
    pub masonry_toggle_mark_file: Option<ShortcutModifier>,
    /// Floating-mode zoom spring speed in 1/s (0-60, default 20); `0` = instant snap.
    pub zoom_animation_speed: f32,
    /// Degrees per Ctrl+Up/Down precise-rotation input (0.1-45, default 2).
    pub precise_rotation_step_degrees: f32,
    /// Wheel zoom multiplier per notch (1.01-2.0, default 1.02; 1.05 = +5%).
    pub zoom_step: f32,

    /// Max zoom in percent (10-100000, default 1000); caps wheel zoom and the Long Strip zoom bar.
    pub max_zoom_percent: f32,

    // Ctrl+wheel vertical pan speed in px per wheel step (default 20; applied with a 0.1 floor).
    pub ctrl_scroll_up_pan_speed_px_per_step: f32,
    pub ctrl_scroll_down_pan_speed_px_per_step: f32,
    // Shift+wheel horizontal pan normalized to viewport width: 20 = 8% of width per step (scaled /20; floor 0.1 px).
    pub shift_scroll_up_pan_speed_px_per_step: f32,
    pub shift_scroll_down_pan_speed_px_per_step: f32,

    // Wheel notch multipliers applied before actions read steps (0.1-10.0, default 1.0).
    pub scroll_vertical_power: f32,
    pub scroll_horizontal_power: f32,
    // Per-event clamp on normalized wheel steps (1-25, default 6).
    pub scroll_vertical_max_steps_per_event: f32,
    pub scroll_horizontal_max_steps_per_event: f32,
    // Trackpad point delta that counts as one wheel tick (10-200, default 50).
    pub scroll_vertical_points_per_tick: f32,
    pub scroll_horizontal_points_per_tick: f32,
    // Invert that axis in app interpretation only (never touches OS/mouse settings).
    pub invert_vertical_scroll: bool,
    pub invert_horizontal_scroll: bool,

    /// Long Strip/Masonry drag-pan multiplier (0.1-20, default 1.0 = 1:1 pointer delta).
    pub manga_drag_pan_speed: f32,
    /// Wheel momentum injected per normalized scroll step in px/s (50-20000, default 2400).
    pub manga_wheel_impulse_per_step: f32,
    /// Exponential decay rate for free wheel momentum in 1/s (0.5-40, default 11).
    pub manga_wheel_decay_rate: f32,
    /// Cap on accumulated wheel momentum in px/s (200-30000, default 9000).
    pub manga_wheel_max_velocity: f32,
    /// Critically-damped overscroll edge-spring frequency in Hz (0.5-20, default 4.5).
    pub manga_wheel_edge_spring_hz: f32,
    /// Unitless inertial damping for keyboard/page/autoscroll motion (0.01-0.5, default 0.33); lower glides more smoothly.
    pub manga_inertial_friction: f32,
    /// Arrow-key scroll speed in px per press (1-5000, default 140).
    pub manga_arrow_scroll_speed: f32,
    /// Masonry columns per row (2-100, default 5), capped by `masonry_items_per_row_max`.
    pub masonry_items_per_row: usize,
    /// Upper cap for `masonry_items_per_row` (2-100, default 10); lowering it also lowers the current value.
    pub masonry_items_per_row_max: usize,
    /// Long Strip/Masonry viewport index backend (default `RTree`; `Auto` picks R-tree at the folder-size threshold).
    pub manga_virtualization_backend: MangaVirtualizationBackend,
    /// Autoscroll anchor dead-zone radius in px (0-400, default 14).
    pub manga_autoscroll_dead_zone_px: f32,
    /// Base autoscroll speed as a multiple of `manga_arrow_scroll_speed` (0.05-20, default 5).
    pub manga_autoscroll_base_speed_multiplier: f32,
    /// Speed multipliers near the dead zone / at the screen edge (0.0-20.0 / 0.05-100.0, defaults 0.6 / 14); cross-guarded min <= max.
    pub manga_autoscroll_min_speed_multiplier: f32,
    pub manga_autoscroll_max_speed_multiplier: f32,
    /// Speed curve exponent from anchor to edge (0.5-6, default 2; 1 = linear).
    pub manga_autoscroll_curve_power: f32,
    /// Absolute speed floor / cap in px/s (defaults 80 / 14000, ranges 0-20000 / 1-50000); cross-guarded floor <= cap.
    pub manga_autoscroll_min_speed_px_per_sec: f32,
    pub manga_autoscroll_max_speed_px_per_sec: f32,
    /// Horizontal / vertical axis speed multipliers (0.05-10, default 1.0).
    pub manga_autoscroll_horizontal_speed_multiplier: f32,
    pub manga_autoscroll_vertical_speed_multiplier: f32,
    /// Indicator alphas 0-255 (circle fill, arrow; defaults 50) and arrow RGB (default 140, 190, 255).
    pub manga_autoscroll_circle_fill_alpha: u8,
    pub manga_autoscroll_arrow_rgb: [u8; 3],
    pub manga_autoscroll_arrow_alpha: u8,

    /// Registry `muted_by_default = true/false`. `remember` sets this and `video_muted_remember` together.
    pub video_muted_by_default: bool,
    /// Start from `state_muted` instead of `video_muted_by_default`.
    pub video_muted_remember: bool,
    /// Initial volume 0.0-1.0 when not remembering; registry `default_volume = <number>` clamps and clears `video_volume_remember`.
    pub video_default_volume: f64,
    /// Start from `state_volume`; registry `default_volume = remember` sets this and zeroes `video_default_volume`.
    pub video_volume_remember: bool,

    // Runtime state persisted in `state.ini` `[State]` (never a preset key); the state_* fields survive relaunch.
    pub state_muted: bool,
    pub state_volume: f64,
    pub state_show_breadcrumb_bar: bool,
    /// Unix seconds of the last update check; suppresses repeat GitHub checks within `update_check_interval_hours`.
    pub state_last_update_check_unix: Option<u64>,
    pub video_loop: bool,
    /// Scrub seek policy: `Adaptive` (fast drag, accurate release), `Accurate`, or `Keyframe`.
    pub video_seek_policy: VideoSeekPolicy,
    pub video_prefer_hardware_decode: bool,
    /// Force software decode; overrides `video_prefer_hardware_decode`.
    pub video_disable_hardware_decode: bool,
    /// Decode VP8/VP9-alpha WebM as opaque when alpha decoding fails instead of failing the load.
    pub video_alpha_opaque_fallback: bool,
    /// When true, video-like playback next/previous skips to video/animated media only; false navigates all files.
    pub videos_only_navigation: bool,
    // Solo video/animated-image priority overrides (`None` = disabled): prev/next fire only while media is playing; play/pause whenever one is active.
    pub video_priority_previous_file_binding: Option<InputBinding>,
    pub video_priority_next_file_binding: Option<InputBinding>,
    pub video_priority_play_pause_binding: Option<InputBinding>,

    pub subtitle_font_family: SubtitleFontFamily,
    /// Percent of the auto-scaled size (50-250, default 100).
    pub subtitle_font_size_percent: u16,
    pub subtitle_text_color: [u8; 3],
    /// Percent 10-100 (default 100).
    pub subtitle_text_opacity: u8,
    // Bold / italic / underline are drawn on top of the cue's own runs.
    pub subtitle_bold: bool,
    pub subtitle_italic: bool,
    pub subtitle_underline: bool,
    pub subtitle_text_edge: SubtitleTextEdge,
    pub subtitle_bg_color: [u8; 3],
    /// Pill opacity percent 0-100 (default 71); `0` skips both pill and pill shadow.
    pub subtitle_bg_opacity: u8,
    /// Percent of video height (0-20, default 3).
    pub subtitle_bottom_margin_percent: u8,
    /// Render ASS/SSA via libass (exact styles/positioning/karaoke); SRT/VTT use the overlay (default on; falls back if libass fails).
    pub subtitle_exact_ass: bool,

    pub startup_window_mode: StartupWindowMode,

    pub single_instance: bool,
    /// Check GitHub for a newer release at launch and every `update_check_interval_hours` (1-720, default 6).
    pub check_for_updates: bool,
    pub update_check_interval_hours: u64,
    /// Native title path mode: `auto` (filename in floating, full path elsewhere), `true` (always full), `false` (filename only).
    pub window_title_show_full_path: WindowTitlePathMode,
    /// `Copy Path` separator: `forward_slash` (default) or `native`.
    pub copy_path_separator: CopyPathSeparator,

    pub vsync: bool,
    pub use_hardware_acceleration: bool,
    pub enable_d3d12: bool,

    /// Max `metadata_cache.redb` size in MiB (0-1048576, default 1024; `0` disables the limit); covers dimensions, file type, animation.
    pub metadata_cache_max_size_mb: u64,
    /// RAM budget for per-folder Masonry metadata preload snapshots in MiB (1-1048576, default 2048).
    pub masonry_metadata_ram_cache_limit_mb: u64,
    /// Resident texture cache budget in MiB (64-8192, default 1024). Nothing is evicted below it, so returning to a cached thumbnail is a redraw, not a re-decode.
    pub texture_cache_vram_limit_mb: u64,

    /// Bomb guard in megapixels: images declaring more are refused before decode. Default 256 (~1 GiB RGBA);
    /// typed/INI values beyond the 8-1024 slider range are honored.
    pub max_decode_megapixels: u64,
    /// Megapixels above which an image is "large" (default 16; slider 8-256, typed values honored): limited concurrency slots and RAM check.
    pub large_decode_threshold_megapixels: u32,
    /// Concurrent decodes allowed for large images (1-2, default 1); 1 bounds peak memory on machines also holding textures/video.
    pub parallel_large_decodes: u8,
    /// Refuse decodes needing more than half of available RAM instead of thrashing the pagefile.
    pub decode_memory_guard: bool,
    /// CPU filter for shrinking large images (default `Lanczos3`).
    pub downscale_filter: ImageFilter,
    /// CPU filter for resizing animated GIF frames (default `Triangle`).
    pub gif_resize_filter: ImageFilter,
    // GPU texture filtering for static images / animated images / video frames (default `Linear`).
    pub texture_filter_static: TextureFilter,
    pub texture_filter_animated: TextureFilter,
    pub texture_filter_video: TextureFilter,
    // Mipmaps for Long Strip/Masonry static textures and video first-frame thumbnails.
    pub manga_mipmap_static: bool,
    pub manga_mipmap_video_thumbnails: bool,
    /// Minimum texture side in px before mipmaps are generated (1-4096, default 128).
    pub manga_mipmap_min_side: u32,
    /// White play-button glyph opacity in % on video/animated tiles (0-100, default 33).
    pub manga_play_button_opacity: u8,
    /// Animate a loading spinner on tiles waiting for their texture (after ~300 ms).
    pub show_loading_spinners: bool,
    /// Delay in ms before the navigation loading overlay appears (Floating/Solo Fullscreen next/previous
    /// and Gallery/Masonry folder jumps; 0-5000, default 500; `0` = immediate).
    pub solo_navigation_loading_delay_ms: u32,
    /// Scrim/pill opacity in % (0-100, default 33); the spinner and loading text stay opaque.
    pub solo_navigation_loading_overlay_opacity: u8,
    /// Focus debounce in ms before a hovered/centered animated tile starts preparing (0-2000, default 0 = immediate).
    pub anim_hover_delay_ms: u32,

    /// Apply EXIF camera tags, including orientation/rotation/flip (default on).
    pub metadata_exif: bool,
    /// Probe IPTC editorial tags (copyright, headline, caption, keywords; default off).
    pub metadata_iptc: bool,
    /// Probe XMP packets; master switch for the two sub-toggles below (default off).
    pub metadata_xmp: bool,
    /// Apply XMP `tiff:Orientation` / `crs:Orientation` (needs `metadata_xmp`).
    pub metadata_xmp_orientation: bool,
    /// Apply best-effort Camera Raw `crs:*` crop and tonal adjustments (needs `metadata_xmp`).
    pub metadata_xmp_adjustments: bool,
    /// Probe C2PA Content Credentials (provenance, AI flags, edit history).
    pub metadata_c2pa: bool,
    /// Probe embedded ICC color profiles and transform to sRGB.
    pub metadata_icc: bool,
    /// Probe proprietary camera MakerNotes and use their orientation fallback.
    pub metadata_makernotes: bool,

    /// Active preset file (`presets/<name>.ini`); persisted in `state.ini`, never written into a preset.
    pub active_preset: Option<String>,
}
