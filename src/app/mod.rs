//! `ImageViewer` state, shared constants, and crate-internal re-exports of the `app` submodules.

#![allow(unused_imports)]

use crate::config::SubtitleFontFamily;
use crate::prelude::*;

pub(crate) mod app_loop;
pub(crate) mod bootstrap;
pub(crate) mod cache_state;
pub(crate) mod core_state;
pub(crate) mod decode;
pub(crate) mod device_loss;
pub(crate) mod diagnostics;
pub(crate) mod dialogs;
pub(crate) mod exit;
pub(crate) mod files;
pub(crate) mod floating_zoom;
pub(crate) mod folder;
pub(crate) mod fullscreen;
pub(crate) mod help;
pub(crate) mod history;
pub(crate) mod input;
pub(crate) mod manga;
pub(crate) mod masonry;
pub(crate) mod media;
pub(crate) mod metadata;
pub(crate) mod navigation;
pub(crate) mod paths;
pub(crate) mod platform;
pub(crate) mod runtime_diag;
pub(crate) mod settings;
pub(crate) mod solo;
pub(crate) mod startup_prewarm;
pub(crate) mod stash;
pub(crate) mod state;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod theme;
pub(crate) mod ui;
pub(crate) mod update;
pub(crate) mod video;
pub(crate) mod window;
pub(crate) mod workers;

pub(crate) use cache_state::*;
pub(crate) use core_state::*;
pub(crate) use decode::*;
pub(crate) use device_loss::*;
pub(crate) use diagnostics::*;
pub(crate) use dialogs::*;
pub(crate) use exit::*;
pub(crate) use files::*;
pub(crate) use floating_zoom::*;
pub(crate) use folder::*;
pub(crate) use fullscreen::*;
pub(crate) use help::*;
pub(crate) use history::*;
pub(crate) use input::*;
pub(crate) use manga::*;
pub(crate) use masonry::*;
pub(crate) use media::*;
pub(crate) use metadata::*;
pub(crate) use navigation::*;
pub(crate) use paths::*;
pub(crate) use platform::*;
pub(crate) use runtime_diag::*;
pub(crate) use settings::*;
pub(crate) use solo::*;
pub(crate) use startup_prewarm::*;
pub(crate) use stash::*;
pub(crate) use state::*;
pub(crate) use theme::*;
pub(crate) use ui::*;
pub(crate) use update::*;
pub(crate) use video::*;
pub(crate) use window::*;
pub(crate) use workers::*;

impl Default for SettingsModal {
    fn default() -> Self {
        Self {
            open: false,
            screen: None,
            window_geometry: None,
            geometry_save_due: None,
            native_hwnd: 0,
            requested_rect: None,
            place_frames: 0,
            tab: SettingsTabSlot::Tab(crate::settings_registry::SettingsTab::General),
            search: String::new(),
            focus_search: false,
            selected: None,
            presets: Vec::new(),
            selected_preset_values: None,
            values: [0.0; crate::settings_registry::SETTINGS.len()],
            texts: Vec::new(),
            new_name: String::new(),
            rename: None,
            status: None,
            status_is_error: false,
            pending_confirm: None,
            save_due_at: None,
            row_rects: Vec::new(),
            row_menu: None,
            capture: None,
            row_menu_rect: None,
        }
    }
}

impl Default for MasonryItemLayout {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            source_width: 0,
            source_height: 0,
        }
    }
}

impl Default for FullscreenViewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            zoom_target: 1.0,
            offset: egui::Vec2::ZERO,
            precise_rotation_degrees: 0.0,
            precise_rotation_target_degrees: 0.0,
            rotation_steps: 0,
            flip_horizontal: false,
            flip_vertical: false,
        }
    }
}

/// The one frame a floating media swap spends changing the window's client size.
///
/// The surface is still old-client-sized: the media is painted full-client in it so the
/// compositor's non-uniform scale into the new client lands on the target aspect (no CPU
/// rescale, no extra frame), and the native rect is written before Present so no composition
/// shows the old rect. Armed only for an unrotated view whose new client matches the media
/// aspect (`arm_floating_resize_pre_distort`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingResizePreDistortFrame {
    pub(crate) old_client_size_pt: egui::Vec2,
    pub(crate) target_client_size_pt: egui::Vec2,
}

/// Tolerance in points for matching the content rectangle against a pending layout target.
pub(crate) const FLOATING_LAYOUT_SIZE_TOLERANCE_PT: f32 = 2.0;
/// Bounded fallback for `pending_floating_layout` when the target size never lands.
/// Kept below `TRANSITION_CLOAK_CAP` so a timeout reveal has applied the floating fit first.
pub(crate) const PENDING_FLOATING_LAYOUT_TIMEOUT: Duration = Duration::from_millis(120);
/// Bounded fallback for `pending_fullscreen_layout` when the target rect never lands.
/// Kept below `TRANSITION_CLOAK_CAP` so a timeout reveal has applied the fullscreen fit first.
pub(crate) const PENDING_FULLSCREEN_LAYOUT_TIMEOUT: Duration = Duration::from_millis(120);

/// A floating layout waiting for the window to reach its target size before the zoom changes.
/// Leaving fullscreen keeps the fullscreen zoom/render while the window shrinks; when the
/// content rect matches the placement (or the bounded fallback expires) the zoom switches to
/// the floating fit, or stays untouched when `reset_fit` is false
/// (`fullscreen_reset_fit_on_mode_switch = false`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingFloatingLayout {
    /// Inner size in points the placement asked the window to take.
    pub(crate) target_inner_size: egui::Vec2,
    /// When the state was armed; the bounded fallback applies the zoom if the size never lands.
    pub(crate) armed_at: Instant,
    /// Reset the zoom to the floating fit; false leaves the current zoom/pan untouched.
    pub(crate) reset_fit: bool,
    /// Floating fit zoom applied when `reset_fit` is true.
    pub(crate) target_zoom: f32,
    /// Exact floating view restored when a non-reset exit reaches its target size.
    pub(crate) restore_view: Option<FloatingViewRestore>,
    /// Strip -> Floating exit: keeps the fullscreen-fit frame across the swap's async media
    /// completion until the window reaches the floating target size.
    pub(crate) from_strip_exit: bool,
    /// Fullscreen fit bounds captured on a Strip -> Floating exit so a later same-item dimension
    /// update fits against the fullscreen size while the window is still shrinking.
    pub(crate) fullscreen_bounds: Option<egui::Vec2>,
}

/// Floating window view captured on entering fullscreen; leaving returns to it instead of to
/// the fullscreen camera or a stale corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingTransitionSnapshot {
    /// Physical outer window rectangle at the moment fullscreen was entered.
    pub(crate) outer_rect_physical: crate::window_geometry::Rect,
    /// Logical pixels-per-point at capture, used to rescale logical values across DPI changes.
    pub(crate) ppp: f32,
    /// Client (inner) size in logical points at capture.
    pub(crate) inner_size: egui::Vec2,
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    pub(crate) inside_window_locked: bool,
    pub(crate) floating_size_cap: Option<egui::Vec2>,
}

/// Logical floating view state restored once the exit placement reaches its target size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingViewRestore {
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    pub(crate) offset: egui::Vec2,
    pub(crate) inside_window_locked: bool,
    pub(crate) floating_size_cap: Option<egui::Vec2>,
}

/// One captured frame standing over a pending placement.
#[derive(Debug)]
pub(crate) struct TransitionCover {
    /// Monotonic request generation this frame was captured for.
    pub(crate) generation: u64,
    /// Target rectangle the placement will take.
    pub(crate) rect: crate::window_geometry::Rect,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) pixels: Vec<u32>,
    /// `(x, y, width, height)` crop of the captured frame: the solo media quad for a
    /// Fullscreen → Floating shrink, in physical pixels; `None` = whole frame aspect-fit
    /// (Floating → Fullscreen and every other placement).
    pub(crate) source_crop: Option<(i32, i32, i32, i32)>,
}

/// Screenshot delivered asynchronously by `egui::Context::request_screenshot`.
#[cfg(target_os = "windows")]
pub(crate) struct PendingTransitionScreenshot {
    pub(crate) generation: u64,
    pub(crate) rect: crate::window_geometry::Rect,
    pub(crate) image: std::sync::Arc<egui::ColorImage>,
    /// `(x, y, width, height)` crop of `image` for a Fullscreen → Floating shrink; `None` = whole frame.
    pub(crate) source_crop: Option<(i32, i32, i32, i32)>,
}

/// A transition screenshot request still in flight: generation, placement and frame size, so
/// wait frames keep it alive instead of replacing it before the renderer can hand it back.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TransitionCoverRequest {
    pub(crate) generation: u64,
    pub(crate) rect: crate::window_geometry::Rect,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

pub(crate) struct ImageViewer {
    pub(crate) image: Option<LoadedImage>,
    pub(crate) texture: Option<egui::TextureHandle>,
    /// Dimensions of `texture`; kept so the last frame stays visible while replacement media loads.
    pub(crate) image_texture_dims: Option<(u32, u32)>,
    /// Memo for `current_image_cached_dimensions`, whose cache lookup can block behind the
    /// metadata-cache writer (redb commit/fsync) on saturated disks; keyed on every input.
    pub(crate) image_cached_dims_memo: Cell<Option<ImageCachedDimsMemo>>,
    /// Whether the current static image texture was uploaded with mipmaps enabled.
    /// Used to trigger a one-time quality upgrade when users zoom out after initial load.
    pub(crate) image_texture_mipmap_enabled: bool,
    /// Current texture frame index (for animation detection)
    pub(crate) texture_frame: usize,
    pub(crate) image_list: Vec<PathBuf>,
    /// Stable signature for the current `image_list` contents.
    pub(crate) image_list_signature: u64,
    /// Decoded-image cache for fast back/forward navigation in image mode.
    pub(crate) decoded_image_cache: moka::sync::Cache<String, Arc<CachedDecodedImage>>,
    /// In-RAM dimensions per (path, metadata options mask). The solo frame/LOD/probe loops
    /// read this instead of stat-ing or WIC-probing the same file on the UI thread.
    pub(crate) solo_dim_memo: RefCell<HashMap<(PathBuf, u16), (u32, u32)>>,
    /// Async dimension probes already submitted, stamped so a dropped batch can retry.
    pub(crate) solo_dim_pending: RefCell<HashMap<(PathBuf, u16), Instant>>,
    /// (path, options mask) pairs whose decode failed: never resubmitted on zoom/pan ticks.
    pub(crate) failed_decode_memo: HashSet<(PathBuf, u16)>,
    /// Texture-ready image neighbors for fullscreen solo navigation.
    pub(crate) solo_image_texture_cache: HashMap<String, CachedSoloImageTexture>,
    /// LRU order for the texture-ready image neighbor cache.
    pub(crate) solo_image_texture_cache_order: VecDeque<String>,
    /// Cached directory index used to avoid rescanning unchanged folders on every navigation step.
    pub(crate) media_directory_index: MediaDirectoryIndex,
    /// Pending async directory scan for the currently loaded media path.
    pub(crate) pending_media_directory_scan:
        Option<crossbeam_channel::Receiver<DirectoryScanResult>>,
    pub(crate) pending_media_directory_target: Option<PathBuf>,
    pub(crate) pending_media_directory_scan_kind: Option<PendingMediaDirectoryScanKind>,
    pub(crate) pending_media_directory_started_at: Option<Instant>,
    /// Pending async folder jump from a folder card/breadcrumb in Gallery or Masonry.
    pub(crate) pending_folder_navigation: Option<PendingFolderNavigation>,
    /// Next/previous/first/last navigation requested before the initial directory list resolves;
    /// replayed as soon as the scan applies so startup input is never dropped.
    pub(crate) pending_solo_navigation: Option<SoloPendingNavigation>,
    pub(crate) next_media_load_request_id: u64,
    pub(crate) media_load_coordinator: MediaLoadCoordinator,
    /// Latest-only background probe worker for floating/fullscreen navigation windows.
    pub(crate) solo_probe_coordinator: SoloProbeCoordinator,
    /// Active non-blocking media load (if any).
    pub(crate) pending_media_load: Option<PendingMediaLoad>,
    /// Startup image prewarm receiver adopted for the active pending image load.
    pub(crate) startup_prewarm_rx: Option<StartupPrewarmReceiver>,
    pub(crate) next_manga_video_load_request_id: u64,
    pub(crate) manga_video_load_coordinator: MangaFocusedVideoLoadCoordinator,
    /// Active async manga-focused video startup request.
    pub(crate) pending_manga_video_load: Option<PendingMangaFocusedVideoLoad>,
    pub(crate) current_index: usize,
    /// File paths explicitly marked by the user for bulk actions.
    pub(crate) marked_files: HashSet<PathBuf>,
    /// File paths currently prepared on the shell clipboard for cut/copy paste.
    pub(crate) prepared_clipboard_paths: HashMap<PathBuf, FileClipboardOperation>,
    pub(crate) file_action_menu: Option<FileContextMenuState>,
    /// Pointer-anchored menu for the text on the chrome bar (title and breadcrumbs).
    pub(crate) chrome_text_menu: Option<ChromeTextMenuState>,
    /// Title-bar text selected by the bar's own bookkeeping (egui drops its highlight on the next
    /// press); `Copy` reads this.
    pub(crate) title_bar_selection: Option<ChromeTextSelection>,
    /// Position of the primary press in flight on bar text, if one is down.
    pub(crate) title_bar_press: Option<egui::Pos2>,
    /// Font the bar draws its text in, for turning pointer positions into character indices.
    pub(crate) title_bar_font: Option<egui::FontId>,
    /// Title bar text as last drawn, so a selection can be measured and repainted under it.
    pub(crate) title_bar_text_segments: Vec<ChromeTextSegment>,
    /// File whose "Open with" picker waits for the preceding fullscreen exit, plus frames left to wait.
    pub(crate) pending_open_with_path: Option<(PathBuf, u8)>,
    pub(crate) rename_overlay: Option<RenameOverlayState>,
    /// Frames left to re-center the detached delete window while its native window appears.
    pub(crate) delete_dialog_place_frames: u8,
    /// Frames left to re-center the detached rename window while its native window appears.
    pub(crate) rename_dialog_place_frames: u8,
    pub(crate) metadata_viewer: Option<MetadataViewerState>,
    /// File mutations that can still be undone, oldest first. RAM only.
    pub(crate) undo_history: Vec<HistoryAction>,
    pub(crate) redo_history: Vec<HistoryAction>,
    pub(crate) history_confirm: Option<HistoryConfirmState>,
    /// True while a confirmed entry is being applied: the mutations it performs must not record
    /// themselves as new history.
    pub(crate) history_applying: bool,
    /// True while the viewer window is hidden because Settings or Stash is still open; the app
    /// quits once the last of those windows is closed.
    pub(crate) viewer_window_hidden: bool,
    /// A close requested from the app itself (title-bar button, Ctrl+W, Esc) waiting for the
    /// frame driver to resolve it against the open Settings/Stash windows.
    pub(crate) pending_viewer_close: bool,
    /// Inner size the viewer had when it was closed by a Stash/Settings window still being open.
    pub(crate) parked_viewer_inner_size: Option<egui::Vec2>,
    /// Display and outer rect (physical px) the viewer was closed on, captured while still on
    /// screen: the parked window sits beside the desktop, so the OS reports the neighbour's display
    /// (reopening from the Stash measured a fullscreen rect there and came back on monitor 2).
    pub(crate) parked_display: Option<crate::window_geometry::Display>,
    pub(crate) parked_viewer_rect: Option<crate::window_geometry::Rect>,
    /// Rect (physical px) a reopened viewer is being put back at, and the frames it is still
    /// asserted for: coming back from the parked position crosses displays and the OS answers
    /// with a DPI adjustment that rewrites the just-given rect (a fullscreen reopen came back
    /// at the old size in the new display's corner).
    pub(crate) viewer_place_rect: Option<crate::window_geometry::Rect>,
    pub(crate) viewer_place_frames: u8,
    /// Set on a remembered-size return: the next floating layout fits the media into the window
    /// instead of resizing the window to the media.
    pub(crate) restore_viewer_size_pending: bool,
    /// The exact fullscreen camera the viewer was closed at, together with the file it belonged
    /// to: reopening that file from the Stash must come back to this view, not to a fresh fit.
    pub(crate) parked_fullscreen_view: Option<(PathBuf, FullscreenViewState)>,
    /// Set while that camera waits to be re-applied once the reopened file has loaded.
    pub(crate) restore_parked_fullscreen_view_pending: bool,
    /// Active Ctrl+drag marquee selection used to mark multiple files in strip/masonry mode.
    pub(crate) mark_selection_box: Option<MarkSelectionBoxState>,
    pub(crate) pending_single_delete_target: Option<PathBuf>,
    pub(crate) pending_marked_delete_targets: Vec<PathBuf>,
    /// Settings dialog state: every preset setting, the preset list and the help page.
    pub(crate) settings: SettingsModal,
    /// Stash dialog state: the gallery over marked files.
    pub(crate) stash: StashState,
    /// Tracks Ctrl+V hold state so paste triggers once per key press even if key_pressed is swallowed.
    pub(crate) paste_shortcut_ctrl_v_was_down: bool,
    /// Physical numpad key state for the current frame (egui merges numpad keys
    /// into their main-keyboard counterparts, so the shortcut layer reads this).
    pub(crate) numpad_input: NumpadInputState,
    pub(crate) modal_thumbnail_cache: HashMap<PathBuf, ModalThumbnailTexture>,
    /// Background folder scan jobs currently in-flight for placeholder media candidate selection.
    pub(crate) folder_placeholder_preview_scan_pending: HashSet<PathBuf>,
    /// Request channel for queued folder-preview media scans.
    pub(crate) folder_placeholder_preview_scan_request_tx:
        crossbeam_channel::Sender<FolderPlaceholderPreviewScanRequest>,
    /// Worker-thread completion channel for folder-preview media path scans.
    pub(crate) folder_placeholder_preview_scan_result_rx:
        crossbeam_channel::Receiver<FolderPlaceholderPreviewScanResult>,
    /// Background decode jobs currently in-flight for folder-placeholder thumbnails.
    pub(crate) folder_placeholder_thumbnail_pending: HashSet<PathBuf>,
    /// Recently failed folder-placeholder thumbnail loads (for retry backoff).
    pub(crate) folder_placeholder_thumbnail_failures: HashMap<PathBuf, Instant>,
    /// Files known to be undrawable (folder-card/dialog thumbnails, solo neighbours), pinned to
    /// the shape that failed: never decoded again until the file changes (no retry backoff).
    pub(crate) unloadable_files: HashMap<PathBuf, Option<FileStamp>>,
    /// Screen-prioritized folder-placeholder thumbnail queue shared with its workers: the draw
    /// path re-keys every card it paints to the top band, so on-screen cards never wait behind
    /// thumbnails the viewport scrolled past.
    pub(crate) folder_placeholder_thumbnail_scheduler:
        Arc<crate::work_queue::WorkQueue<PathBuf, FolderPlaceholderThumbnailLoadRequest>>,
    pub(crate) folder_placeholder_thumbnail_result_rx:
        crossbeam_channel::Receiver<FolderPlaceholderThumbnailLoadResult>,
    /// Cached per-folder media picks for folder placeholders (max 4 from tail of raw directory order).
    pub(crate) folder_placeholder_thumbnail_cache:
        HashMap<PathBuf, FolderPlaceholderThumbnailSelection>,
    /// Monotonic priority seed for folder-preview scan request ordering.
    pub(crate) folder_placeholder_preview_request_priority_seed: i64,
    /// Short-lived stamp cache to avoid per-frame metadata syscalls while drawing folder previews.
    pub(crate) folder_placeholder_stamp_cache: HashMap<PathBuf, CachedPathStamp>,
    /// Rate limit for rescanning the current folder after external file moves/deletes.
    pub(crate) last_missing_media_refresh_check: Instant,
    pub(crate) zoom: f32,
    pub(crate) zoom_target: f32,
    /// Spring velocity for critically-damped zoom animation.
    pub(crate) zoom_velocity: f32,
    /// Number of 90° clockwise rotations applied to the current loaded image (0-3).
    pub(crate) current_rotation_steps: u8,
    /// Current arbitrary fullscreen image rotation in degrees.
    pub(crate) precise_rotation_degrees: f32,
    pub(crate) precise_rotation_target_degrees: f32,
    pub(crate) precise_rotation_velocity: f32,
    pub(crate) flip_horizontal: bool,
    pub(crate) flip_vertical: bool,
    pub(crate) offset: egui::Vec2,
    pub(crate) is_panning: bool,
    pub(crate) last_mouse_pos: Option<egui::Pos2>,
    /// Last physical screen cursor position (`GetCursorPos` units) for floating image pan: smooth,
    /// zero-jump handoff from the layered zoom stage and outside `main_hwnd` without Win32 capture.
    pub(crate) pan_last_cursor_phys: Option<egui::Pos2>,
    /// Pointer button that started the current pan/window drag: once held, it alone keeps the drag
    /// alive because egui drops the pointer (`hover_pos() == None`) when the cursor leaves the window.
    pub(crate) pan_drag_button: Option<egui::PointerButton>,
    /// Drag detent latched on press (window move vs in-window pan) so window-lag roll-over cannot flip the mode mid-drag.
    pub(crate) pan_drag_moves_window: bool,
    pub(crate) last_pointer_hover_pos: Option<egui::Pos2>,
    pub(crate) last_pointer_activity_at: Instant,
    pub(crate) config: Config,
    /// One-shot deferred preset-file repair for fast startup.
    pub(crate) pending_idle_config_sync: bool,
    /// Current presentation mode plus the latches its transitions set.
    pub(crate) mode_state: ModeState,
    pub(crate) show_controls: bool,
    pub(crate) show_breadcrumb_bar: bool,
    pub(crate) folder_navigation_history: Vec<PathBuf>,
    pub(crate) folder_navigation_history_index: Option<usize>,
    /// Grace timeout for closing the back-history hover popup while transitioning pointer focus.
    pub(crate) breadcrumb_back_history_popup_hover_deadline: Option<Instant>,
    pub(crate) breadcrumb_child_popup_path: Option<PathBuf>,
    pub(crate) breadcrumb_edit_active: bool,
    pub(crate) breadcrumb_edit_text: String,
    /// One-shot focus (with everything selected) for the path field, set when editing starts.
    pub(crate) breadcrumb_edit_focus_requested: bool,
    pub(crate) controls_show_time: Instant,
    pub(crate) error_message: Option<String>,
    /// Last rendered solo error card rect (blocks pan/window-drag/zoom while selecting error text)
    pub(crate) solo_error_panel_rect: Option<egui::Rect>,
    pub(crate) solo_error_copied_until: Option<Instant>,
    /// Whether we should apply post-load layout logic next frame
    pub(crate) image_changed: bool,
    /// For videos, dimensions may be unknown until the first decoded frame.
    /// When true, we retry applying the appropriate layout once dimensions become available.
    pub(crate) pending_media_layout: bool,
    /// When `pending_fullscreen_layout` was armed, for its bounded fallback.
    pub(crate) pending_fullscreen_layout_armed_at: Option<Instant>,
    pub(crate) pending_floating_layout: Option<PendingFloatingLayout>,
    /// Media display dimensions the current `from_strip_exit` pending layout was armed for.
    pub(crate) strip_exit_placeholder_dims: Option<(u32, u32)>,
    /// Fullscreen window was carried to another display and its camera still belongs to the one
    /// it came from: fit it once the new rectangle has landed.
    pub(crate) pending_display_refit: bool,
    /// The display the fullscreen viewer is on, to tell when it has been carried to another one.
    pub(crate) fullscreen_display_origin: Option<(i32, i32)>,
    pub(crate) screen_size: egui::Vec2,
    /// Last `pixels_per_point` a frame ran at; a change means a display scale change.
    pub(crate) last_ppp: f32,
    /// Native window handle of the main window (0 until the window exists).
    pub(crate) main_hwnd: isize,
    pub(crate) last_known_monitor_size: egui::Vec2,
    pub(crate) should_exit: bool,
    pub(crate) toggle_fullscreen: bool,
    /// Force the next fullscreen toggle onto the manual borderless path even when native maximize/restore transitions are enabled.
    pub(crate) toggle_fullscreen_force_borderless: bool,
    /// True when fullscreen toggle was requested by the title-bar maximize/restore button.
    pub(crate) toggle_fullscreen_from_titlebar: bool,
    pub(crate) request_minimize: bool,
    /// Request native maximize (`Some(true)`) or restore (`Some(false)`) for the root window.
    pub(crate) request_native_maximize: Option<bool>,
    /// Physical outer rect before a native maximize: restore returns to the display it came from, not the OS's current guess.
    pub(crate) maximize_restore_anchor: Option<crate::window_geometry::Rect>,
    /// The scale guard restored the window's physical size this frame: position rules stand aside until the rect reaches the viewport.
    pub(crate) scale_restore_in_flight: bool,

    /// Max supported texture side for the active GPU backend; prevents oversized-upload crashes.
    pub(crate) max_texture_side: u32,
    /// Shared egui-wgpu render state for custom WGSL scaling/video shaders (`None` in headless tests).
    pub(crate) wgpu_render_state: Option<eframe::egui_wgpu::RenderState>,
    /// True during the frame in which `self.texture` was created or updated in-place via `.set()`.
    pub(crate) solo_texture_updated_this_frame: bool,
    /// Manga item indices whose animated texture was updated in-place via `.set()` this frame.
    pub(crate) manga_anim_updated_this_frame: HashSet<usize>,

    pub(crate) startup_window_mode_applied: bool,

    pub(crate) pending_window_title: Option<String>,
    pub(crate) resize_direction: ResizeDirection,
    pub(crate) is_resizing: bool,
    /// Image index at the moment we entered fullscreen (used to detect next/prev navigation)
    pub(crate) saved_fullscreen_entry_index: Option<usize>,
    /// Instant-switch latch: 1.0 after fullscreen enter, 0.0 after exit; no current readers (the
    /// transition animation was removed).
    pub(crate) fullscreen_transition: f32,
    /// Target counterpart of `fullscreen_transition`; also write-only (no readers).
    pub(crate) fullscreen_transition_target: f32,
    /// Whether the image was rotated and needs layout update
    pub(crate) image_rotated: bool,
    /// Pending window resize to apply after a frame delay (to prevent flash on fullscreen exit)
    pub(crate) pending_window_resize: Option<(egui::Vec2, egui::Pos2, u8)>,
    /// Whole-rectangle placement waiting for the end of the frame: the window is placed last thing
    /// in the frame, as area gained before the frame that shows it is desktop until presented.
    #[cfg(target_os = "windows")]
    pub(crate) pending_viewer_rect: Option<crate::window_geometry::Rect>,
    /// Set for the one frame a floating media swap changes the window size: the frame is painted
    /// full-client for the new rectangle and the native placement is written before Present so
    /// the compositor never scales a frame drawn for the old client.
    pub(crate) floating_resize_pre_distort_frame: Option<FloatingResizePreDistortFrame>,
    /// The frame the app painted last, kept to stand over a resize that covers a display.
    pub(crate) transition_cover: Option<TransitionCover>,
    #[cfg(target_os = "windows")]
    pub(crate) pending_transition_screenshot:
        std::sync::Arc<parking_lot::Mutex<Option<PendingTransitionScreenshot>>>,
    /// Monotonic generation of the latest transition screenshot request; deliveries with a stale generation are discarded.
    #[cfg(target_os = "windows")]
    pub(crate) transition_cover_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) transition_cover_waits: u8,
    #[cfg(target_os = "windows")]
    pub(crate) transition_cover_request: Option<TransitionCoverRequest>,
    /// The next placement shows another mode, and is covered even if it stays inside the window's
    /// own display area: switching modes resizes the window, and a resize empties it either way.
    pub(crate) cover_next_placement: bool,
    /// Largest inner size a floating window may take on next/prev layout: the first file's size, replaced by the user's resize.
    pub(crate) floating_size_cap: Option<egui::Vec2>,
    /// Last floating window position so next/prev keeps it there instead of re-centring (also the fullscreen exit target).
    pub(crate) floating_window_position: Option<egui::Pos2>,
    /// Outer centre of the floating window in physical px: next/prev and fullscreen exits anchor the centre here, not the top-left.
    pub(crate) floating_window_centre_physical: Option<egui::Pos2>,
    /// Exact `#1` floating state captured on entering fullscreen from floating solo.
    pub(crate) floating_transition_snapshot: Option<FloatingTransitionSnapshot>,
    /// Floating zoom/pan captured for the next fullscreen entry layout.
    pub(crate) pending_floating_fullscreen_view_state: Option<FloatingFullscreenViewState>,

    /// Per-path fullscreen view state (zoom, pan, rotation, flip); only used in fullscreen. Cleared
    /// on exit unless `fullscreen_remember_view_state_in_ram` keeps it.
    pub(crate) fullscreen_view_states: HashMap<PathBuf, FullscreenViewState>,
    /// True when the current fullscreen solo view was explicitly changed by the user: default
    /// fit-to-screen transitions stay false, so next/prev restores only real pan/zoom/rotation memories.
    pub(crate) current_fullscreen_view_has_memory: bool,

    /// One-shot fullscreen-fit override for strip/masonry quick-open into solo fullscreen: start
    /// at the usual fit instead of reviving a cached fullscreen zoom/pan for the target file.
    pub(crate) strip_open_force_fit_path: Option<PathBuf>,

    // ============ VIDEO-SPECIFIC FIELDS ============
    pub(crate) video_player: Option<VideoPlayer>,
    /// Path currently owned by `video_player` / `video_texture`: video loads have no `LoadedImage`,
    /// so this is the authoritative solo-video identity for fullscreen/floating -> strip returns.
    pub(crate) current_video_path: Option<PathBuf>,
    pub(crate) video_texture: Option<egui::TextureHandle>,
    /// Active GPU video shader backend and dimensions (`VideoSurfaceKey::Solo`).
    pub(crate) solo_video_gpu_surface: Option<(crate::wgpu_shaders::GpuVideoSurfaceKind, u32, u32)>,
    /// Path that produced `video_texture` / `solo_video_gpu_surface`; prevents stale cross-video reuse.
    pub(crate) video_texture_source_path: Option<PathBuf>,
    /// Dimensions of `video_texture`; keeps the last frame visible while a new video loads.
    pub(crate) video_texture_dims: Option<(u32, u32)>,
    /// Exact ASS/SSA overlay renderer (standalone `assrender` micro-pipeline; the main playback pipeline is never involved).
    pub(crate) ass_overlay_renderer: AssOverlayRenderer,
    /// The uploaded exact-ASS overlay texture and the frame generation it came from.
    pub(crate) ass_overlay_texture: Option<(u64, egui::TextureHandle)>,
    /// Same, for the focused manga video tile.
    pub(crate) manga_ass_overlay_texture: Option<(u64, egui::TextureHandle)>,
    pub(crate) current_media_type: Option<MediaType>,
    /// Prefetched first-frame thumbnail used while a solo video is still warming up.
    pub(crate) pending_video_thumbnail_placeholder: Option<PendingVideoThumbnailPlaceholder>,
    /// One-shot placeholder keeping the visible strip item on screen while switching back to solo.
    pub(crate) pending_mode_switch_placeholder: Option<ModeSwitchPlaceholder>,
    /// Live strip/grid video player being handed off directly to solo mode without cold restart.
    pub(crate) pending_solo_video_handoff: Option<PendingSoloVideoHandoff>,
    /// Request id of a silent background full-res upgrade when a tile-scaled grid player was handed off straight to solo.
    pub(crate) pending_solo_video_upgrade_request_id: Option<u64>,
    /// Live playhead shared with the worker preparing that upgrade.
    pub(crate) pending_solo_video_upgrade_sync: Option<Arc<SoloVideoUpgradeSync>>,
    /// Full-resolution player warmed off screen until it can replace the LQ one in a single frame.
    pub(crate) staged_solo_video_upgrade: Option<StagedSoloVideoUpgrade>,
    /// Re-dispatch budget for a staged upgrade whose lead the LQ playhead outran.
    pub(crate) solo_video_upgrade_reseek_attempts: u8,
    /// True while the previous solo-media texture stays visible until the replacement load finishes.
    pub(crate) retained_media_placeholder_visible: bool,
    /// Defers zoom/pan reset while a retained solo-media placeholder is still visible.
    pub(crate) defer_media_view_reset: bool,
    /// Index allowed to reuse the pre-strip solo texture/video as a fallback (no stale fullscreen frames on unrelated items).
    pub(crate) strip_entry_placeholder_index: Option<usize>,
    /// Path paired with `strip_entry_placeholder_index`; guards against slot reuse after list refreshes.
    pub(crate) strip_entry_placeholder_path: Option<PathBuf>,
    /// Most recent reason solo video playback is unavailable: preview/zoom stay active, play attempts blocked.
    pub(crate) video_playback_unavailable_reason: Option<String>,
    pub(crate) video_playback_popup_until: Option<Instant>,
    /// Transient title/detail/expiry notice for a failed track switch or a runtime bus error.
    pub(crate) video_notice: Option<(String, String, Instant)>,
    /// Sidecars of the current video, scanned only when the subtitle popup opens.
    pub(crate) external_subtitle_cache: ExternalSubtitleCache,
    /// Rect of the audio/subtitle popup drawn last frame, so pointer over it never pans the image.
    pub(crate) video_track_popup_rect: Option<egui::Rect>,
    pub(crate) show_video_controls: bool,
    pub(crate) video_controls_show_time: Instant,
    pub(crate) mouse_over_video_controls: bool,
    /// Pointer is over the window control buttons (top-right); stops the custom drag handler from stealing clicks.
    pub(crate) mouse_over_window_buttons: bool,
    /// Pointer is over selectable title-bar text; suppresses drag/pan/double-click gestures while selecting/copying.
    pub(crate) mouse_over_title_text: bool,
    /// Pointer is over the chrome bar's drag region (bar rect minus the button zone, outside
    /// fullscreen; title labels are not excluded here; `drag_can_start` rejects them separately
    /// via `mouse_over_title_text`). Filled by `draw_controls` while the bar draws, which runs
    /// after `handle_input` and before `draw_image`, so `draw_image`'s drag-start reads the
    /// current frame's value and a bar press starts a window drag like a native title bar.
    pub(crate) mouse_over_title_bar_drag_handle: bool,
    /// Title-bar FAB menu button or popup is active: keeps the title bar visible and blocks click-through into the view.
    pub(crate) title_bar_menu_active: bool,
    /// Title-bar text is being drag-selected; stays true even if the pointer leaves the bar mid-drag.
    pub(crate) title_text_dragging: bool,
    pub(crate) is_seeking: bool,
    /// Seekbar fraction to display while dragging (prevents flicker)
    pub(crate) seek_preview_fraction: Option<f32>,
    /// Last fraction actually sent to the player during an active drag.
    pub(crate) seek_last_requested_fraction: Option<f32>,
    pub(crate) last_seek_sent_at: Instant,
    pub(crate) seek_was_playing: bool,
    pub(crate) is_volume_dragging: bool,
    /// Smoothed visual value used to animate the volume slider thumb.
    pub(crate) volume_slider_visual: f32,
    /// Short guard after wheel-adjusting FPS/volume sliders: no accidental main-view zoom when the pointer leaves the bar.
    pub(crate) media_slider_wheel_guard_until: Option<Instant>,
    /// Deferred solo-video audio switch to reduce visible stutter on large files.
    pub(crate) pending_solo_audio_track_switch: Option<(Instant, usize, VideoAudioSelection)>,
    pub(crate) pending_manga_audio_track_switches: HashMap<usize, (Instant, VideoAudioSelection)>,
    // ============ RESIZE STATE FIELDS ============
    pub(crate) resize_start_outer_pos: Option<egui::Pos2>,
    pub(crate) resize_start_inner_size: Option<egui::Vec2>,
    /// Global screen cursor position when resize started (from Windows API GetCursorPos)
    pub(crate) resize_start_cursor_screen: Option<egui::Pos2>,
    pub(crate) resize_last_size: Option<egui::Vec2>,
    /// Outer position when a manual floating-window drag starts, in physical screen pixels
    /// (`GetCursorPos` units), so a mid-drag `pixels_per_point` change cannot leak into the delta.
    pub(crate) floating_drag_start_outer_pos: Option<egui::Pos2>,
    /// Screen cursor position when a manual floating-window drag starts, in physical pixels
    /// (`GetCursorPos` units) to match `OuterPosition` after `drag_floating_window_without_native_snap`.
    pub(crate) floating_drag_start_cursor_screen: Option<egui::Pos2>,
    /// True once the active floating-window drag passes the click deadzone, so click/double-click tremor never jiggles the window.
    pub(crate) floating_drag_threshold_crossed: bool,
    /// Suppresses floating autosize while zoomed media exceeds the viewport: set by an explicit user drag/resize in zoom-inside-window mode.
    pub(crate) floating_zoom_inside_window_locked: bool,
    /// Zoom value handed off from the layered floating zoom stage; suppresses redundant autosize while unchanged.
    pub(crate) floating_zoom_settled_zoom: Option<f32>,
    /// Last decoded solo video frame (O(1) refcounted `Bytes`) for CPU resampling during floating zoom.
    pub(crate) last_video_frame: Option<crate::video_player::VideoFrame>,
    /// `stream_time` PTS of the solo frame last uploaded, so the subtitle overlay reads the
    /// same clock as the picture. `None` falls back to the player's displayed position.
    pub(crate) solo_video_frame_pts: Option<Duration>,
    /// Reusable Win32 layered window for zero-flicker floating scroll zoom.
    #[cfg(target_os = "windows")]
    pub(crate) zoom_stage_window: Option<crate::windows_zoom_stage::ZoomStageWindow>,
    /// Active floating scroll-zoom session driving `zoom_stage_window`.
    #[cfg(target_os = "windows")]
    pub(crate) floating_zoom_session: Option<FloatingZoomSession>,
    /// L3-resident proxy of the zoom source for the current gesture (built once; dropped on gesture end or source-frame change).
    #[cfg(target_os = "windows")]
    pub(crate) floating_zoom_source_proxy: Option<FloatingZoomSourceProxy>,
    /// DIB contents identity of the last committed stage frame, for pure-pan reuse.
    #[cfg(target_os = "windows")]
    pub(crate) floating_zoom_last_pan_key: Option<FloatingZoomPanKey>,
    /// Unified primary double-click tracker across `zoom_stage_window` and `main_hwnd`.
    pub(crate) floating_primary_double_click: FloatingPrimaryDoubleClickState,
    /// Secondary press captured on `zoom_stage_window` while RMB was still held on reveal (for split right-click).
    pub(crate) pending_zoom_stage_secondary_press: Option<PendingZoomStageClick>,

    // ============ PERFORMANCE OPTIMIZATION FIELDS ============
    pub(crate) needs_repaint: bool,
    pub(crate) last_activity_time: Instant,
    pub(crate) is_idle: bool,
    pub(crate) idle_frame_skip_counter: u32,

    pub(crate) perf_metrics: PerfMetrics,

    // ============ FPS DEBUG OVERLAY ============
    pub(crate) fps_last_frame_at: Instant,
    pub(crate) fps_last_active_frame_at: Instant,
    pub(crate) fps_last_frame_was_active: bool,
    pub(crate) fps_smoothed: f32,
    pub(crate) fps_last_dt_s: f32,
    pub(crate) fps_overlay_smoothed: f32,
    pub(crate) fps_overlay_last_dt_s: f32,
    pub(crate) fps_overlay_last_update_at: Instant,
    /// Active monitor refresh rate used to keep FPS overlay & scroll physics vsync-aware.
    pub(crate) fps_display_refresh_hz: Option<f32>,
    pub(crate) last_monitor_refresh_hz_check_at: Instant,
    pub(crate) last_monitor_refresh_hz_hwnd: isize,

    pub(crate) update_dialog_open: bool,
    pub(crate) pending_manual_update_check: bool,

    /// CJK font bytes loaded from the system, kept so a subtitle font change can rebuild the
    /// whole egui font set without losing them. `None` until the first load is requested.
    pub(crate) windows_cjk_font_data: Option<Vec<(String, Arc<egui::FontData>)>>,
    pub(crate) pending_windows_cjk_font_load:
        Option<crossbeam_channel::Receiver<Vec<(String, Vec<u8>)>>>,
    /// System subtitle font bytes for the family they were loaded for; the inner `None`
    /// records a family whose font files are missing, so it is not retried every frame.
    pub(crate) subtitle_font_data: Option<(SubtitleFontFamily, Option<SubtitleFontData>)>,
    pub(crate) pending_subtitle_font_load: Option<(
        SubtitleFontFamily,
        crossbeam_channel::Receiver<Option<SubtitleFontData>>,
    )>,
    /// `(subtitle family, CJK font count, system face loaded)` currently installed in egui, so
    /// the font set is rebuilt only when one of them changes.
    pub(crate) installed_font_set: Option<(SubtitleFontFamily, usize, bool)>,
    pub(crate) pending_file_size_probe:
        Option<crossbeam_channel::Receiver<(PathBuf, Option<String>)>>,
    pub(crate) pending_file_size_probe_path: Option<PathBuf>,
    pub(crate) current_file_size_label: Option<String>,
    pub(crate) current_file_size_label_path: Option<PathBuf>,

    /// Whether GStreamer has been initialized (deferred until first video load)
    pub(crate) gstreamer_initialized: bool,

    /// Keep the window hidden until initial layout is applied, so the default empty window never flashes at startup.
    pub(crate) startup_window_shown: bool,
    /// True while DWMWA_CLOAK hides the window across eframe's frame-1 `set_visible(true)` and initial resize swap.
    pub(crate) startup_window_cloaked: bool,
    /// Post-show reveal tracker: uncloaks once a frame at target size has swapped (or deadline hits).
    pub(crate) startup_reveal: Option<StartupRevealState>,
    /// Used as a safety fallback to avoid staying hidden forever (e.g., if a video never yields dimensions).
    pub(crate) startup_hide_started_at: Instant,

    // ============ MANGA READING MODE FIELDS ============
    /// Re-open the last solo item when returning immediately from masonry without touching the strip.
    pub(crate) pending_masonry_solo_reentry: Option<PendingMasonrySoloReentry>,
    /// Saved masonry viewport state while temporarily opening a single item fullscreen.
    pub(crate) strip_return_masonry_state: Option<MasonryReturnState>,
    /// Exact image-list snapshot captured entering solo from masonry; restored from RAM before return so cached layout signatures still match.
    pub(crate) strip_return_masonry_list_snapshot: Option<Vec<PathBuf>>,
    pub(crate) masonry_mode_session_snapshot: Option<MasonryModeSessionSnapshot>,
    /// True while solo fullscreen is keeping masonry caches alive for potential middle-click return.
    pub(crate) strip_return_preserve_masonry_cache: bool,
    /// Image-list signature whose masonry runtime cache must stay resident across mode switches.
    pub(crate) masonry_runtime_cache_signature: u64,
    pub(crate) masonry_items_per_row: usize,
    pub(crate) show_manga_toggle: bool,
    /// Pointer position that triggered the last mode switch; while it stays there the bottom overlays stay down.
    pub(crate) bottom_overlays_reveal_anchor: Option<egui::Pos2>,
    pub(crate) manga_toggle_show_time: Instant,

    pub(crate) show_manga_zoom_bar: bool,
    pub(crate) manga_zoom_bar_show_time: Instant,
    pub(crate) manga_zoom_plus_held: bool,
    pub(crate) manga_zoom_minus_held: bool,
    pub(crate) manga_zoom_hold_start: Instant,
    /// Vertical scroll offset in manga mode, in logical points from the top of the strip.
    pub(crate) manga_scroll_offset: f32,
    pub(crate) manga_scroll_target: f32,
    pub(crate) manga_scroll_velocity: f32,
    /// `manga_scroll_offset` carried at f64 precision so the wheel spring can still settle at
    /// deep offsets, where one f32 ULP is coarser than the settle epsilon. `None` means resync.
    pub(crate) manga_scroll_exact_offset: Option<f64>,
    /// True while mouse-wheel momentum physics owns vertical strip scrolling.
    pub(crate) manga_wheel_scroll_active: bool,
    /// Monotonic wall-clock timestamp of the previous active scroll physics tick.
    pub(crate) last_manga_scroll_tick: Option<Instant>,
    /// True on the frame immediately following a wake from idle (`last_manga_scroll_tick` reset),
    /// so frame 2 uses exact `1/refresh_hz` instead of tiny `t_vsync1 - t_wake` phase remainder.
    pub(crate) manga_scroll_just_woke_from_idle: bool,
    /// Cached per-frame scroll dt (seconds) shared between `handle_input` and `draw_manga_mode`.
    pub(crate) manga_scroll_frame_dt_s: Option<f32>,
    pub(crate) last_manga_wheel_input_at: Option<Instant>,
    pub(crate) manga_loader: Option<MangaLoader>,
    /// Signature of the image list currently represented by `manga_loader.dimension_cache`.
    pub(crate) manga_dimension_cache_list_signature: u64,
    /// In-memory per-folder masonry metadata (path -> dims/media kind), kept across folder switches until exit under a global RAM cap.
    pub(crate) masonry_folder_metadata_ram_cache: MasonryFolderMetadataRamCache,
    /// Non-zero `image_list_signature` whose async masonry dimension updates are ignored to keep layout geometry stable.
    pub(crate) masonry_authoritative_dimension_signature: u64,
    /// Folder key backing the active authoritative masonry-dimension snapshot.
    pub(crate) masonry_authoritative_dimension_folder: Option<PathBuf>,
    pub(crate) manga_texture_cache: MangaTextureCache,
    /// Decoded-image mailbox drained on the UI thread so visible uploads can win over speculative ones.
    pub(crate) manga_decoded_mailbox: VecDeque<DecodedImage>,
    pub(crate) manga_scrollbar_dragging: bool,
    pub(crate) masonry_scrollbar_last_motion_at: Option<Instant>,
    pub(crate) masonry_autoscroll_last_motion_at: Option<Instant>,
    pub(crate) manga_autoscroll_active: bool,
    /// Anchor point where middle-click autoscroll was activated.
    pub(crate) manga_autoscroll_anchor: Option<egui::Pos2>,
    pub(crate) manga_autoscroll_middle_hold_tracking: bool,
    /// Latched once middle button stays held past the press frame; when set, releasing middle click cancels autoscroll.
    pub(crate) manga_autoscroll_cancel_on_middle_release: bool,
    pub(crate) manga_autoscroll_middle_hold_started_at: Option<Instant>,
    pub(crate) manga_shift_wheel_pan_velocity_x: f32,
    /// Fractional wheel-tick backlog for discrete solo scroll-bound actions: whole ticks fire once, remainders carry over between frames.
    pub(crate) solo_scroll_tick_accumulator: f32,
    pub(crate) solo_scroll_tick_accumulator_x: f32,

    /// Cached total height of all manga pages for the current zoom/screen height, avoiding an O(n) scan per scroll tick.
    pub(crate) manga_total_height_cache: f32,
    pub(crate) manga_total_height_cache_zoom: f32,
    pub(crate) manga_total_height_cache_screen_y: f32,
    pub(crate) manga_total_height_cache_len: usize,
    pub(crate) manga_total_height_cache_valid: bool,

    /// Cached cumulative Y offsets for manga pages. When valid: `len == image_list.len() + 1`
    /// and page `i` spans `offsets[i]..offsets[i+1]` in absolute strip coordinates.
    pub(crate) manga_layout_offsets: Vec<f32>,
    pub(crate) manga_strip_spatial_index: Option<MangaSpatialIndex>,

    /// Cached per-item layout for masonry mode (absolute strip coordinates).
    pub(crate) masonry_layout_items: Vec<MasonryItemLayout>,
    pub(crate) masonry_spatial_index: Option<MangaSpatialIndex>,
    pub(crate) masonry_layout_total_height: f32,
    pub(crate) masonry_layout_screen_x: f32,
    pub(crate) masonry_layout_items_per_row: usize,
    pub(crate) masonry_layout_len: usize,
    pub(crate) masonry_layout_list_signature: u64,
    pub(crate) masonry_layout_valid: bool,
    /// Whether the cached masonry layout was built for Gallery (`true`) or Masonry (`false`).
    pub(crate) masonry_layout_is_gallery: bool,
    /// Dimension/layout updates received during masonry navigation, applied once motion settles to avoid repeated relayouts.
    pub(crate) masonry_layout_invalidation_deferred: bool,
    /// Smallest Long Strip item index whose dimension update was deferred mid-scroll.
    pub(crate) manga_strip_deferred_dim_min_idx: Option<usize>,
    /// True while settled visible manga pages still have deferred mipmaps upgrading.
    pub(crate) manga_visible_mipmap_upgrade_pending: bool,
    /// Pending masonry dimension updates waiting to be committed into layout.
    pub(crate) masonry_pending_dimension_updates: HashSet<usize>,
    /// Context used for lazy transient uploads (such as tiled strip placeholders).
    pub(crate) egui_ctx: Option<egui::Context>,
    /// Reusable per-frame scratch buffers to avoid hot-path allocations.
    pub(crate) manga_visible_indices_scratch: Vec<usize>,
    pub(crate) manga_visible_indices_draw_scratch: Vec<usize>,
    pub(crate) manga_visible_set_scratch: HashSet<usize>,
    pub(crate) manga_mailbox_budget_scratch: Vec<(usize, usize)>,
    /// True when the previous update ran under VSync immediate pacing: backs upload SwapBuffers-stall backoff without counting intentional sleeps.
    pub(crate) manga_last_upload_vsync_paced: bool,
    pub(crate) last_manga_nav_active_at: Option<Instant>,
    /// Earliest instant when post-scroll deferred mipmap upgrades can begin after settle debounce.
    pub(crate) manga_deferred_mipmap_wake_at: Option<Instant>,
    /// Non-blocking Long Strip dimension pre-probing state across the folder.
    pub(crate) strip_dim_warmup_cursor: usize,
    pub(crate) strip_dim_warmup_list_signature: u64,
    pub(crate) strip_dim_warmup_complete: bool,
    pub(crate) strip_dim_warmup_last_tick_at: Instant,
    /// Cached visible set & inputs for skipping redundant `demand_outstanding` lock churn.
    pub(crate) manga_demand_last_visible: Vec<usize>,
    pub(crate) manga_demand_last_target_side: u32,
    pub(crate) manga_demand_last_list_signature: u64,
    pub(crate) manga_demand_last_layout: MangaLayoutMode,
    pub(crate) manga_demand_last_checked_at: Instant,

    pub(crate) masonry_metadata_preload_active: bool,
    pub(crate) masonry_metadata_preload_total: usize,
    pub(crate) masonry_metadata_preload_loaded: usize,
    pub(crate) masonry_metadata_preload_cursor: usize,
    pub(crate) masonry_metadata_preload_list_signature: u64,
    pub(crate) masonry_metadata_preload_restore_index: Option<usize>,
    /// Keep the warmup overlay visible briefly so fast scans still show progress feedback.
    pub(crate) masonry_metadata_preload_overlay_hold_until: Option<Instant>,
    /// Defer first warm-up tick so folder travel can paint destination + overlay first.
    pub(crate) masonry_metadata_preload_defer_first_tick: bool,
    pub(crate) masonry_metadata_preload_stall_since: Option<Instant>,
    /// Deferred folder-travel restore payload applied after masonry metadata warmup completes.
    pub(crate) pending_masonry_folder_travel_restore: Option<(usize, f32)>,
    pub(crate) masonry_navigation_was_active: bool,
    pub(crate) masonry_quality_refine_due_at: Option<Instant>,
    pub(crate) masonry_quality_refine_frames_remaining: u8,

    /// Cooldown frames before updating preload queue (prevents cache churn during rapid navigation)
    pub(crate) manga_preload_cooldown: u32,
    pub(crate) manga_last_preload_update: std::time::Instant,
    pub(crate) manga_last_strip_playback_background_tick: std::time::Instant,
    pub(crate) manga_last_scroll_position: f32,
    pub(crate) manga_cache_target_capacity: usize,
    pub(crate) manga_target_texture_side: u32,
    /// Visible item still needs a request while nothing is in flight: keeps the pump alive without pointer input (backlog counters only report in-flight work).
    pub(crate) manga_demand_outstanding: bool,
    pub(crate) manga_demand_pump_at: Instant,
    /// Visible index with no cached texture while the loader may still call it satisfied.
    pub(crate) manga_texture_missing_since: HashMap<usize, Instant>,
    pub(crate) manga_placeholder_spinners_left: usize,
    pub(crate) manga_tile_uploads_left: usize,
    /// Set when visible/prefetch tiles remained un-uploaded after exhausting the per-frame budget.
    pub(crate) manga_tile_uploads_pending_repaint: bool,
    /// Textures uploaded by the last `manga_process_pending_loads` pass (diag trace).
    pub(crate) manga_uploads_last_pass: usize,
    /// Items drained by that pass and its wall time, always reported in the frame line.
    pub(crate) manga_upload_items_last_pass: usize,
    pub(crate) manga_upload_ms_last_pass: f64,
    /// Repairs spent per index: `(heals, window_start)`; bounds work on a genuinely broken file.
    pub(crate) manga_texture_heal_budget: HashMap<usize, (u32, Instant)>,
    /// First-seen instant per in-flight decode index, for stale in-flight eviction.
    pub(crate) manga_inflight_since: HashMap<usize, Instant>,
    pub(crate) manga_pending_probe_since: HashMap<usize, Instant>,
    /// Earliest time the next stale in-flight/dimension-probe scan may run.
    pub(crate) manga_stale_scan_at: Instant,
    pub(crate) manga_upload_batch_limit: usize,
    /// Visible-set signature the decode queue was last re-keyed from: the frame-path screen sync runs only when the viewport changed.
    pub(crate) manga_screen_priority_signature: (u64, usize, bool, bool),
    pub(crate) manga_visible_indices_last: usize,
    pub(crate) manga_visible_strip_equivalent_last: f32,
    pub(crate) manga_visible_indices_peak: usize,
    pub(crate) manga_pending_loads_peak: usize,
    pub(crate) manga_pending_decoded_peak: usize,
    pub(crate) manga_ttv_pending: HashMap<usize, Instant>,
    pub(crate) manga_ttv_samples_ms: VecDeque<f32>,
    pub(crate) manga_arrow_left_was_down: bool,
    pub(crate) manga_arrow_right_was_down: bool,
    pub(crate) prev_image_mouse_repeat_at: Option<Instant>,
    pub(crate) next_image_mouse_repeat_at: Option<Instant>,
    pub(crate) solo_preload_momentum: SoloPreloadMomentum,
    pub(crate) solo_preload_momentum_until: Option<Instant>,
    /// Inputs of the last submitted solo probe window; an unchanged window is not rebuilt every frame.
    pub(crate) solo_probe_window_signature: u64,
    pub(crate) solo_probe_window_at: Option<Instant>,
    /// A dimension probe finished: rebuild the neighbor window once the active batch drains.
    pub(crate) solo_probe_reschedule_pending: bool,
    /// Bumped when a solo texture cache entry is added/removed: the neighbour preload pass only has new work when this changes.
    pub(crate) solo_texture_cache_generation: u64,
    /// Inputs of the last neighbour texture preload pass, and when it ran.
    pub(crate) solo_preload_window_signature: u64,
    pub(crate) solo_preload_window_at: Option<Instant>,
    pub(crate) manga_prev_image_mouse_repeat_at: Option<Instant>,
    pub(crate) manga_next_image_mouse_repeat_at: Option<Instant>,

    // ============ MANGA VIDEO PLAYBACK FIELDS ============
    /// Manga-mode video players keyed by image-list index; only the focused one plays, others are paused or not yet created.
    pub(crate) manga_video_players: HashMap<usize, VideoPlayer>,
    /// Path paired with each manga video player. Prevents index reuse from controlling the wrong decoder.
    pub(crate) manga_video_player_paths: HashMap<usize, PathBuf>,
    /// RAM-only last playback position (seconds) for previewed videos, kept only while the item is visible.
    pub(crate) manga_video_preview_resume_secs: HashMap<usize, f64>,
    /// Path-keyed preview positions that survive index churn between strip/masonry previews and solo playback.
    pub(crate) manga_video_preview_resume_by_path: HashMap<PathBuf, f64>,
    /// Manga-mode video textures keyed by image-list index: latest frame texture for RGBA / fallback videos.
    pub(crate) manga_video_textures: HashMap<usize, (egui::TextureHandle, u32, u32)>,
    /// Active GPU video shader backend and dimensions (`VideoSurfaceKey::Manga(idx)`) keyed by list index.
    pub(crate) manga_video_gpu_surfaces:
        HashMap<usize, (crate::wgpu_shaders::GpuVideoSurfaceKind, u32, u32)>,
    /// Path paired with each live manga video texture: index-only ownership is unsafe across strip/fullscreen churn because list slots are reused.
    pub(crate) manga_video_texture_paths: HashMap<usize, PathBuf>,
    /// Monotonic last-used stamp for each resident manga video texture / GPU surface (LRU eviction).
    pub(crate) manga_video_texture_last_used: HashMap<usize, u64>,
    pub(crate) manga_video_texture_use_clock: u64,
    /// Videos that failed focused playback startup, with the failure time so the memo expires.
    pub(crate) manga_video_failed: HashMap<usize, Instant>,
    /// Rate-limits the "control queue refused play" diag line.
    pub(crate) last_video_play_refused_log: Option<Instant>,
    /// Focused (playing) video index in manga mode; only one video plays at a time, all others are paused.
    pub(crate) manga_focused_video_index: Option<usize>,
    /// `stream_time` PTS of the focused manga tile's frame last uploaded + its tile index: keeps the
    /// overlay locked to the texture on screen across seeks. `None` falls back to the player position.
    pub(crate) manga_focused_video_frame_pts: Option<(usize, Duration)>,
    /// Newly prerolled focused manga video whose `play_async()` waits until frame 0 has been uploaded, painted and presented.
    pub(crate) manga_video_pending_play_after_paint: Option<usize>,
    /// Per-hover forensic trace budget populated only when `RIV_DIAG=1`: `(index, arrived_at, frames_logged, last_pts)`.
    pub(crate) diag_hover_trace: Option<(usize, Instant, u8, Option<Duration>)>,
    /// Hovered media index in masonry, from pointer position; drives hover autoplay and masonry hover zoom/LOD.
    pub(crate) manga_hovered_media_index: Option<usize>,
    /// Earliest time masonry hover autoplay may resume; extended while the user scrolls/pans/zooms/autoscrolls.
    pub(crate) manga_hover_autoplay_resume_at: Instant,
    /// Max live manga video players; beyond this the furthest-from-view players are disposed.
    pub(crate) manga_max_video_players: usize,
    /// Animated images (GIFs) in manga mode, keyed by image-list index; hold the LoadedImage with all frames.
    pub(crate) manga_animated_images: HashMap<usize, LoadedImage>,
    /// Focused animated image index in manga mode; only this item may animate/stream.
    pub(crate) manga_focused_anim_index: Option<usize>,
    /// Media indices that could not produce a drawable texture, kept with the path and stamp they
    /// failed at: the tile paints an X and stops requesting decodes until path or stamp changes.
    pub(crate) manga_unloadable_media: HashMap<usize, (PathBuf, Option<FileStamp>)>,
    /// When the unloadable marks above were last re-stamped (`stat` each, throttled).
    pub(crate) manga_unloadable_recheck_at: Instant,

    // ============ GIF PLAYBACK CONTROL FIELDS ============
    pub(crate) gif_paused: bool,
    pub(crate) gif_seeking: bool,
    pub(crate) gif_seek_preview_frame: Option<usize>,
    /// Optional FPS override for animated WebP/GIF media; `None` keeps native per-frame timing.
    pub(crate) webp_fps_override: Option<u32>,
    pub(crate) webp_custom_fps: u32,
    pub(crate) webp_custom_fps_input: String,
    pub(crate) webp_show_custom_fps_slider: bool,
    pub(crate) webp_fps_custom_media_path: Option<PathBuf>,
    /// Fast memoized WEBP animation probes for strip/masonry placeholder overlays.
    pub(crate) animation_probe_cache: HashMap<PathBuf, (FileStamp, bool)>,

    // ============ BACKGROUND ANIMATION STREAMING ============
    /// Background decoder stream for the non-manga animation: frames append to `self.image`
    /// progressively so playback starts immediately.
    pub(crate) anim_stream_rx: Option<crossbeam_channel::Receiver<ImageFrame>>,
    pub(crate) anim_stream_path: Option<PathBuf>,
    /// `true` once the background decoder has finished (sender dropped).
    pub(crate) anim_stream_done: bool,
    /// Stabilized frame count for the GIF/WebP seekbar while streaming.
    pub(crate) anim_seekbar_total_frames: Option<usize>,
    /// Solo frame to jump to once the stream reaches it (the frame the manga placeholder was parked at).
    pub(crate) anim_resume_pending: Option<usize>,
    /// Focused strip animation captured for Solo entry (see PendingAnimHandoff).
    pub(crate) pending_solo_anim_handoff: Option<PendingAnimHandoff>,
    /// Background Solo-resolution re-stream after a handoff: frames collect in `anim_upgrade_frames` until they cover the playhead, then swap into `self.image` wholesale.
    pub(crate) anim_upgrade_rx: Option<crossbeam_channel::Receiver<ImageFrame>>,
    pub(crate) anim_upgrade_frames: Vec<ImageFrame>,
    pub(crate) anim_upgrade_ended: bool,

    /// Per-index streaming receivers for manga animated WebPs; multiple animations stream in parallel.
    pub(crate) manga_anim_streams: HashMap<usize, crossbeam_channel::Receiver<ImageFrame>>,
    /// Whether each manga animated-image entry is still streaming (`true`) or done (`false`).
    pub(crate) manga_anim_stream_done: HashMap<usize, bool>,
    /// Manga indices confirmed non-animated or failed to decode, so they are not retried forever.
    pub(crate) manga_anim_failed: HashSet<usize>,
    pub(crate) manga_anim_seekbar_total_frames: HashMap<usize, usize>,
    /// Frame each animated image was parked at (by path): the tile shows it as placeholder and playback resumes from it.
    pub(crate) manga_anim_resume_by_path: HashMap<PathBuf, usize>,
    /// In-flight async prep of focused animated images (first frame / windowed load off-thread):
    /// scrolling never waits; the tile shows its thumbnail until the prep lands.
    pub(crate) manga_anim_preps: HashMap<usize, crossbeam_channel::Receiver<MangaAnimPrepResult>>,
    /// When the focused animated index first became focused (hover/center stability for the
    /// `anim_hover_delay_ms` debounce; any scroll source that churns focus resets it).
    pub(crate) manga_anim_focus_since: Option<(usize, Instant)>,
    /// Parked animated indices whose current frame still needs uploading into the tile texture slot (e.g. frames returned from Solo).
    pub(crate) manga_anim_placeholder_uploads: HashSet<usize>,
    /// A keyboard scroll binding (pan/page keys) was physically held at the last animated-texture
    /// update — animation prep holds only for this, never for mouse scroll/hover.
    pub(crate) manga_anim_keyboard_nav_held: bool,

    // ============ MANGA VIDEO CONTROLS FIELDS ============
    pub(crate) manga_video_seeking: bool,
    pub(crate) manga_video_seek_preview_fraction: Option<f32>,
    pub(crate) manga_video_seek_last_requested_fraction: Option<f32>,
    pub(crate) manga_video_seek_was_playing: bool,
    pub(crate) manga_video_last_seek_sent: Instant,
    pub(crate) manga_video_volume_dragging: bool,
    /// User-chosen mute state for manga videos (persists across changes); `None` = config default.
    pub(crate) manga_video_user_muted: Option<bool>,
    pub(crate) manga_video_user_volume: Option<f64>,

    // ============ SINGLE INSTANCE FIELDS ============
    /// Receiver for file paths from secondary instances (single-instance mode)
    #[cfg(target_os = "windows")]
    pub(crate) file_receiver: Option<FileReceiver>,
}

/// Applies decoder-rank preferences from `Config` before any GStreamer init:
/// `GST_PLUGIN_FEATURE_RANK` is only read during `gst::init()`, so a late apply is ignored.
pub(crate) fn apply_decoder_preferences_from_config(config: &Config) {
    // Not a decoder rank: the VP8/VP9-alpha fallback is read live by playback and thumbnails.
    crate::video_player::set_alpha_opaque_fallback_enabled(config.video_alpha_opaque_fallback);
    // The still-image decode ceiling is read by worker threads that never see `&Config`.
    crate::image_loader::set_max_decode_megapixels(config.max_decode_megapixels);
    crate::image_loader::set_large_decode_threshold_megapixels(
        config.large_decode_threshold_megapixels,
    );
    crate::image_loader::set_parallel_large_decodes(config.parallel_large_decodes);
    crate::image_loader::set_memory_guard_enabled(config.decode_memory_guard);
    // Store the GStreamer decoder preference without probing GStreamer DLLs on image startup; `apply_pending_decoder_preference_before_gst_init()` applies it right before `gst::init()`.
    crate::video_player::set_pending_decoder_preference(
        crate::video_player::PendingDecoderPreference {
            use_hardware_acceleration: config.use_hardware_acceleration,
            prefer_hardware_decode: config.video_prefer_hardware_decode,
            disable_hardware_decode: config.video_disable_hardware_decode,
            enable_d3d12: config.enable_d3d12,
        },
    );
}

impl Default for ImageViewer {
    fn default() -> Self {
        Self::with_config(Config::load())
    }
}

impl ImageViewer {
    pub(crate) fn with_config(config: Config) -> Self {
        // Built-ins are regenerated whenever their bytes drift from the embedded template.
        let _ = crate::settings_registry::ensure_builtin_presets();

        // Must run before anything can call `gst::init()`: applying lazily in `VideoPlayer::new` (after
        // probe workers may have run init) silently drops hardware preference — including the d3d12av1dec AV1-hang demotion.
        apply_decoder_preferences_from_config(&config);

        let show_breadcrumb_bar = config.state_show_breadcrumb_bar;
        let (
            folder_placeholder_preview_scan_request_tx,
            folder_placeholder_preview_scan_request_rx,
        ) = crossbeam_channel::bounded::<FolderPlaceholderPreviewScanRequest>(256);
        let (folder_placeholder_preview_scan_result_tx, folder_placeholder_preview_scan_result_rx) =
            crossbeam_channel::bounded::<FolderPlaceholderPreviewScanResult>(128);
        let (folder_placeholder_thumbnail_scheduler, folder_placeholder_thumbnail_wake_rx) =
            crate::work_queue::WorkQueue::new();
        let folder_placeholder_thumbnail_worker_count = std::thread::available_parallelism()
            .map_or(1usize, |count| if count.get() >= 8 { 2 } else { 1 });
        let (folder_placeholder_thumbnail_result_tx, folder_placeholder_thumbnail_result_rx) =
            crossbeam_channel::bounded::<FolderPlaceholderThumbnailLoadResult>(128);

        crate::async_runtime::spawn_blocking_or_thread(
            "folder-placeholder-preview-worker",
            move || {
                run_folder_placeholder_preview_scan_worker(
                    folder_placeholder_preview_scan_request_rx,
                    folder_placeholder_preview_scan_result_tx,
                );
            },
        );

        for worker_idx in 0..folder_placeholder_thumbnail_worker_count {
            let scheduler = Arc::downgrade(&folder_placeholder_thumbnail_scheduler);
            let wake_rx = folder_placeholder_thumbnail_wake_rx.clone();
            let result_tx = folder_placeholder_thumbnail_result_tx.clone();
            crate::async_runtime::spawn_blocking_or_thread(
                &format!("folder-placeholder-thumbnail-worker-{}", worker_idx),
                move || {
                    run_folder_placeholder_thumbnail_load_worker(scheduler, wake_rx, result_tx);
                },
            );
        }

        let masonry_items_per_row = config
            .masonry_items_per_row
            .clamp(2, config.masonry_items_per_row_max.clamp(2, 100));
        let masonry_metadata_ram_cache_max_bytes = config
            .masonry_metadata_ram_cache_limit_mb
            .saturating_mul(1024 * 1024);
        let texture_cache_budget_bytes =
            crate::manga_loader::texture_cache_budget_bytes(config.texture_cache_vram_limit_mb);

        let mut viewer = Self {
            image: None,
            texture: None,
            image_texture_dims: None,
            image_cached_dims_memo: Cell::new(None),
            image_texture_mipmap_enabled: false,
            texture_frame: 0,
            image_list: Vec::new(),
            image_list_signature: 0,
            decoded_image_cache: moka::sync::Cache::builder()
                .max_capacity(DECODED_IMAGE_CACHE_MAX_BYTES)
                .weigher(|_, value: &Arc<CachedDecodedImage>| {
                    let frame_bytes =
                        value.first_frame.memory_bytes().min(u32::MAX as usize) as u32;
                    frame_bytes.saturating_add(256)
                })
                .build(),
            solo_dim_memo: RefCell::new(HashMap::new()),
            solo_dim_pending: RefCell::new(HashMap::new()),
            failed_decode_memo: HashSet::new(),
            solo_image_texture_cache: HashMap::new(),
            solo_image_texture_cache_order: VecDeque::new(),
            media_directory_index: MediaDirectoryIndex::default(),
            pending_media_directory_scan: None,
            pending_media_directory_target: None,
            pending_media_directory_scan_kind: None,
            pending_media_directory_started_at: None,
            pending_folder_navigation: None,
            pending_solo_navigation: None,
            next_media_load_request_id: 1,
            media_load_coordinator: MediaLoadCoordinator::new(),
            solo_probe_coordinator: SoloProbeCoordinator::new(),
            pending_media_load: None,
            startup_prewarm_rx: None,
            next_manga_video_load_request_id: 1,
            manga_video_load_coordinator: MangaFocusedVideoLoadCoordinator::new(),
            pending_manga_video_load: None,
            current_index: 0,
            marked_files: HashSet::new(),
            prepared_clipboard_paths: HashMap::new(),
            file_action_menu: None,
            chrome_text_menu: None,
            title_bar_selection: None,
            title_bar_press: None,
            title_bar_font: None,
            title_bar_text_segments: Vec::new(),
            pending_open_with_path: None,
            rename_overlay: None,
            delete_dialog_place_frames: 0,
            rename_dialog_place_frames: 0,
            metadata_viewer: None,
            undo_history: Vec::new(),
            redo_history: Vec::new(),
            history_confirm: None,
            history_applying: false,
            viewer_window_hidden: false,
            pending_viewer_close: false,
            parked_viewer_inner_size: None,
            parked_display: None,
            parked_viewer_rect: None,
            viewer_place_rect: None,
            viewer_place_frames: 0,
            restore_viewer_size_pending: false,
            parked_fullscreen_view: None,
            restore_parked_fullscreen_view_pending: false,
            mark_selection_box: None,
            pending_single_delete_target: None,
            pending_marked_delete_targets: Vec::new(),
            settings: SettingsModal::default(),
            stash: StashState::default(),
            paste_shortcut_ctrl_v_was_down: false,
            numpad_input: NumpadInputState::default(),
            modal_thumbnail_cache: HashMap::new(),
            folder_placeholder_preview_scan_pending: HashSet::new(),
            folder_placeholder_preview_scan_request_tx,
            folder_placeholder_preview_scan_result_rx,
            folder_placeholder_thumbnail_pending: HashSet::new(),
            folder_placeholder_thumbnail_failures: HashMap::new(),
            unloadable_files: HashMap::new(),
            folder_placeholder_thumbnail_scheduler,
            folder_placeholder_thumbnail_result_rx,
            folder_placeholder_thumbnail_cache: HashMap::new(),
            folder_placeholder_preview_request_priority_seed: 0,
            folder_placeholder_stamp_cache: HashMap::new(),
            last_missing_media_refresh_check: Instant::now(),
            zoom: 1.0,
            zoom_target: 1.0,
            zoom_velocity: 0.0,
            current_rotation_steps: 0,
            precise_rotation_degrees: 0.0,
            precise_rotation_target_degrees: 0.0,
            precise_rotation_velocity: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
            offset: egui::Vec2::ZERO,
            is_panning: false,
            last_mouse_pos: None,
            pan_last_cursor_phys: None,
            pan_drag_button: None,
            pan_drag_moves_window: false,
            last_pointer_hover_pos: None,
            last_pointer_activity_at: Instant::now(),
            config,
            // A test viewer must never write a preset: `Drop` flushes this flag to `config.save()`, overwriting
            // the live preset with whatever the test mutated. The sandboxed config dir in `app_dirs` is the
            // second line of defence; this stops the write from being requested at all.
            pending_idle_config_sync: !cfg!(test),
            mode_state: ModeState::default(),
            show_controls: false,
            show_breadcrumb_bar,
            folder_navigation_history: Vec::new(),
            folder_navigation_history_index: None,
            breadcrumb_back_history_popup_hover_deadline: None,
            breadcrumb_child_popup_path: None,
            breadcrumb_edit_active: false,
            breadcrumb_edit_text: String::new(),
            breadcrumb_edit_focus_requested: false,
            controls_show_time: Instant::now(),
            error_message: None,
            solo_error_panel_rect: None,
            solo_error_copied_until: None,
            image_changed: false,
            pending_media_layout: false,
            pending_fullscreen_layout_armed_at: None,
            pending_floating_layout: None,
            strip_exit_placeholder_dims: None,
            pending_display_refit: false,
            fullscreen_display_origin: None,
            screen_size: egui::Vec2::new(1920.0, 1080.0),
            last_ppp: 0.0,
            main_hwnd: 0,
            last_known_monitor_size: egui::Vec2::new(1920.0, 1080.0),
            should_exit: false,
            toggle_fullscreen: false,
            toggle_fullscreen_force_borderless: false,
            toggle_fullscreen_from_titlebar: false,
            request_minimize: false,
            request_native_maximize: None,
            maximize_restore_anchor: None,
            scale_restore_in_flight: false,
            max_texture_side: 8192,
            wgpu_render_state: None,
            solo_texture_updated_this_frame: false,
            manga_anim_updated_this_frame: HashSet::new(),
            startup_window_mode_applied: false,
            pending_window_title: None,
            resize_direction: ResizeDirection::None,
            is_resizing: false,
            saved_fullscreen_entry_index: None,
            fullscreen_transition: 0.0,
            fullscreen_transition_target: 0.0,
            image_rotated: false,
            pending_window_resize: None,
            #[cfg(target_os = "windows")]
            pending_viewer_rect: None,
            floating_resize_pre_distort_frame: None,
            transition_cover: None,
            #[cfg(target_os = "windows")]
            pending_transition_screenshot: std::sync::Arc::new(parking_lot::Mutex::new(None)),
            #[cfg(target_os = "windows")]
            transition_cover_generation: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            transition_cover_waits: 0,
            #[cfg(target_os = "windows")]
            transition_cover_request: None,
            cover_next_placement: false,
            floating_size_cap: None,
            floating_window_position: None,
            floating_window_centre_physical: None,
            floating_transition_snapshot: None,
            pending_floating_fullscreen_view_state: None,
            fullscreen_view_states: HashMap::new(),
            current_fullscreen_view_has_memory: false,
            strip_open_force_fit_path: None,
            // Video-specific fields
            video_player: None,
            current_video_path: None,
            video_texture: None,
            solo_video_gpu_surface: None,
            video_texture_source_path: None,
            video_texture_dims: None,
            ass_overlay_renderer: AssOverlayRenderer::new(),
            ass_overlay_texture: None,
            manga_ass_overlay_texture: None,
            current_media_type: None,
            pending_video_thumbnail_placeholder: None,
            pending_mode_switch_placeholder: None,
            pending_solo_video_handoff: None,
            pending_solo_video_upgrade_request_id: None,
            pending_solo_video_upgrade_sync: None,
            staged_solo_video_upgrade: None,
            solo_video_upgrade_reseek_attempts: 0,
            retained_media_placeholder_visible: false,
            defer_media_view_reset: false,
            strip_entry_placeholder_index: None,
            strip_entry_placeholder_path: None,
            video_playback_unavailable_reason: None,
            video_playback_popup_until: None,
            video_notice: None,
            external_subtitle_cache: ExternalSubtitleCache::default(),
            video_track_popup_rect: None,
            show_video_controls: false,
            video_controls_show_time: Instant::now(),
            mouse_over_video_controls: false,
            mouse_over_window_buttons: false,
            mouse_over_title_text: false,
            mouse_over_title_bar_drag_handle: false,
            title_bar_menu_active: false,
            title_text_dragging: false,
            is_seeking: false,
            seek_preview_fraction: None,
            seek_last_requested_fraction: None,
            last_seek_sent_at: Instant::now(),
            seek_was_playing: false,
            is_volume_dragging: false,
            volume_slider_visual: 0.0,
            media_slider_wheel_guard_until: None,
            pending_solo_audio_track_switch: None,
            pending_manga_audio_track_switches: HashMap::new(),
            // Resize state fields
            resize_start_outer_pos: None,
            resize_start_inner_size: None,
            resize_start_cursor_screen: None,
            resize_last_size: None,
            floating_drag_start_outer_pos: None,
            floating_drag_start_cursor_screen: None,
            floating_drag_threshold_crossed: false,
            floating_zoom_inside_window_locked: false,
            floating_zoom_settled_zoom: None,
            last_video_frame: None,
            solo_video_frame_pts: None,
            #[cfg(target_os = "windows")]
            zoom_stage_window: None,
            #[cfg(target_os = "windows")]
            floating_zoom_session: None,
            #[cfg(target_os = "windows")]
            floating_zoom_source_proxy: None,
            #[cfg(target_os = "windows")]
            floating_zoom_last_pan_key: None,
            floating_primary_double_click: FloatingPrimaryDoubleClickState::default(),
            pending_zoom_stage_secondary_press: None,

            // Performance optimization fields
            needs_repaint: false,
            last_activity_time: Instant::now(),
            is_idle: true,
            idle_frame_skip_counter: 0,
            perf_metrics: PerfMetrics::default(),

            fps_last_frame_at: Instant::now(),
            fps_last_active_frame_at: Instant::now(),
            fps_last_frame_was_active: false,
            fps_smoothed: 0.0,
            fps_last_dt_s: 0.0,
            fps_overlay_smoothed: 0.0,
            fps_overlay_last_dt_s: 0.0,
            fps_overlay_last_update_at: Instant::now(),
            fps_display_refresh_hz: get_primary_monitor_refresh_hz(),
            last_monitor_refresh_hz_check_at: Instant::now(),
            last_monitor_refresh_hz_hwnd: 0,

            update_dialog_open: false,
            pending_manual_update_check: false,
            windows_cjk_font_data: None,
            pending_windows_cjk_font_load: None,
            subtitle_font_data: None,
            pending_subtitle_font_load: None,
            // egui starts with its own default set: no CJK extras, the built-in face.
            installed_font_set: Some((SubtitleFontFamily::Default, 0, false)),
            pending_file_size_probe: None,
            pending_file_size_probe_path: None,
            current_file_size_label: None,
            current_file_size_label_path: None,
            gstreamer_initialized: false,

            startup_window_shown: false,
            startup_window_cloaked: false,
            startup_reveal: None,
            startup_hide_started_at: Instant::now(),

            // Manga reading mode fields
            pending_masonry_solo_reentry: None,
            strip_return_masonry_state: None,
            strip_return_masonry_list_snapshot: None,
            masonry_mode_session_snapshot: None,
            strip_return_preserve_masonry_cache: false,
            masonry_runtime_cache_signature: 0,
            masonry_items_per_row,
            show_manga_toggle: false,
            bottom_overlays_reveal_anchor: None,
            manga_toggle_show_time: Instant::now(),
            show_manga_zoom_bar: false,
            manga_zoom_bar_show_time: Instant::now(),
            manga_zoom_plus_held: false,
            manga_zoom_minus_held: false,
            manga_zoom_hold_start: Instant::now(),
            manga_scroll_offset: 0.0,
            manga_scroll_target: 0.0,
            manga_scroll_velocity: 0.0,
            manga_scroll_exact_offset: None,
            manga_wheel_scroll_active: false,
            last_manga_scroll_tick: None,
            manga_scroll_just_woke_from_idle: false,
            manga_scroll_frame_dt_s: None,
            last_manga_wheel_input_at: None,
            manga_loader: None,
            manga_dimension_cache_list_signature: 0,
            masonry_folder_metadata_ram_cache: MasonryFolderMetadataRamCache::new(
                masonry_metadata_ram_cache_max_bytes,
            ),
            masonry_authoritative_dimension_signature: 0,
            masonry_authoritative_dimension_folder: None,
            manga_texture_cache: MangaTextureCache::with_byte_budget(texture_cache_budget_bytes),
            manga_decoded_mailbox: VecDeque::new(),
            manga_scrollbar_dragging: false,
            masonry_scrollbar_last_motion_at: None,
            masonry_autoscroll_last_motion_at: None,
            manga_autoscroll_active: false,
            manga_autoscroll_anchor: None,
            manga_autoscroll_middle_hold_tracking: false,
            manga_autoscroll_cancel_on_middle_release: false,
            manga_autoscroll_middle_hold_started_at: None,
            manga_shift_wheel_pan_velocity_x: 0.0,
            solo_scroll_tick_accumulator: 0.0,
            solo_scroll_tick_accumulator_x: 0.0,

            manga_total_height_cache: 0.0,
            manga_total_height_cache_zoom: 1.0,
            manga_total_height_cache_screen_y: 0.0,
            manga_total_height_cache_len: 0,
            manga_total_height_cache_valid: false,
            manga_layout_offsets: Vec::new(),
            manga_strip_spatial_index: None,

            masonry_layout_items: Vec::new(),
            masonry_spatial_index: None,
            masonry_layout_total_height: 0.0,
            masonry_layout_screen_x: 0.0,
            masonry_layout_items_per_row: 0,
            masonry_layout_len: 0,
            masonry_layout_list_signature: 0,
            masonry_layout_valid: false,
            masonry_layout_is_gallery: false,
            masonry_layout_invalidation_deferred: false,
            manga_strip_deferred_dim_min_idx: None,
            manga_visible_mipmap_upgrade_pending: false,
            masonry_pending_dimension_updates: HashSet::new(),
            egui_ctx: None,
            manga_visible_indices_scratch: Vec::new(),
            manga_visible_indices_draw_scratch: Vec::new(),
            manga_visible_set_scratch: HashSet::new(),
            manga_mailbox_budget_scratch: Vec::new(),
            manga_last_upload_vsync_paced: false,
            last_manga_nav_active_at: None,
            manga_deferred_mipmap_wake_at: None,
            strip_dim_warmup_cursor: 0,
            strip_dim_warmup_list_signature: 0,
            strip_dim_warmup_complete: false,
            strip_dim_warmup_last_tick_at: Instant::now(),
            manga_demand_last_visible: Vec::new(),
            manga_demand_last_target_side: 0,
            manga_demand_last_list_signature: 0,
            manga_demand_last_layout: MangaLayoutMode::LongStrip,
            manga_demand_last_checked_at: Instant::now(),

            masonry_metadata_preload_active: false,
            masonry_metadata_preload_total: 0,
            masonry_metadata_preload_loaded: 0,
            masonry_metadata_preload_cursor: 0,
            masonry_metadata_preload_list_signature: 0,
            masonry_metadata_preload_restore_index: None,
            masonry_metadata_preload_overlay_hold_until: None,
            masonry_metadata_preload_defer_first_tick: false,
            masonry_metadata_preload_stall_since: None,
            pending_masonry_folder_travel_restore: None,
            masonry_navigation_was_active: false,
            masonry_quality_refine_due_at: None,
            masonry_quality_refine_frames_remaining: 0,

            manga_preload_cooldown: 0,
            manga_last_preload_update: Instant::now(),
            manga_last_strip_playback_background_tick: Instant::now(),
            manga_last_scroll_position: 0.0,
            manga_cache_target_capacity: 64,
            manga_target_texture_side: 4096,
            manga_demand_outstanding: false,
            manga_demand_pump_at: Instant::now(),
            manga_texture_missing_since: HashMap::new(),
            manga_placeholder_spinners_left: Self::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME,
            manga_tile_uploads_left: Self::MANGA_TILE_UPLOAD_MAX_PER_FRAME,
            manga_tile_uploads_pending_repaint: false,
            manga_uploads_last_pass: 0,
            manga_upload_items_last_pass: 0,
            manga_upload_ms_last_pass: 0.0,
            manga_texture_heal_budget: HashMap::new(),
            manga_inflight_since: HashMap::new(),
            manga_pending_probe_since: HashMap::new(),
            manga_stale_scan_at: Instant::now(),
            manga_upload_batch_limit: 4,
            manga_screen_priority_signature: (0, 0, false, false),
            manga_visible_indices_last: 0,
            manga_visible_strip_equivalent_last: 0.0,
            manga_visible_indices_peak: 0,
            manga_pending_loads_peak: 0,
            manga_pending_decoded_peak: 0,
            manga_ttv_pending: HashMap::new(),
            manga_ttv_samples_ms: VecDeque::new(),
            manga_arrow_left_was_down: false,
            manga_arrow_right_was_down: false,
            prev_image_mouse_repeat_at: None,
            next_image_mouse_repeat_at: None,
            solo_preload_momentum: SoloPreloadMomentum::Neutral,
            solo_preload_momentum_until: None,
            solo_probe_window_signature: 0,
            solo_probe_window_at: None,
            solo_probe_reschedule_pending: false,
            solo_texture_cache_generation: 0,
            solo_preload_window_signature: 0,
            solo_preload_window_at: None,
            manga_prev_image_mouse_repeat_at: None,
            manga_next_image_mouse_repeat_at: None,

            // Manga video playback fields
            manga_video_players: HashMap::new(),
            manga_video_player_paths: HashMap::new(),
            manga_video_preview_resume_secs: HashMap::new(),
            manga_video_preview_resume_by_path: HashMap::new(),
            manga_video_textures: HashMap::new(),
            manga_video_gpu_surfaces: HashMap::new(),
            manga_video_texture_paths: HashMap::new(),
            manga_video_texture_last_used: HashMap::new(),
            manga_video_texture_use_clock: 0,
            manga_video_failed: HashMap::new(),
            last_video_play_refused_log: None,
            manga_focused_video_index: None,
            manga_focused_video_frame_pts: None,
            manga_video_pending_play_after_paint: None,
            diag_hover_trace: None,
            manga_hovered_media_index: None,
            manga_hover_autoplay_resume_at: Instant::now(),
            manga_max_video_players: 3, // Keep at most 3 video players alive
            manga_animated_images: HashMap::new(),
            manga_focused_anim_index: None,
            manga_unloadable_media: HashMap::new(),
            manga_unloadable_recheck_at: Instant::now(),

            // GIF playback control fields
            gif_paused: false,
            gif_seeking: false,
            gif_seek_preview_frame: None,
            webp_fps_override: Some(Self::ANIMATED_IMAGE_CUSTOM_DEFAULT_FPS),
            webp_custom_fps: Self::ANIMATED_IMAGE_CUSTOM_DEFAULT_FPS,
            webp_custom_fps_input: Self::ANIMATED_IMAGE_CUSTOM_DEFAULT_FPS.to_string(),
            webp_show_custom_fps_slider: true,
            webp_fps_custom_media_path: None,
            animation_probe_cache: HashMap::new(),

            // Background animation streaming fields
            anim_stream_rx: None,
            anim_stream_path: None,
            anim_stream_done: true,
            anim_seekbar_total_frames: None,
            anim_resume_pending: None,
            pending_solo_anim_handoff: None,
            anim_upgrade_rx: None,
            anim_upgrade_frames: Vec::new(),
            anim_upgrade_ended: false,
            manga_anim_streams: HashMap::new(),
            manga_anim_stream_done: HashMap::new(),
            manga_anim_failed: HashSet::new(),
            manga_anim_seekbar_total_frames: HashMap::new(),
            manga_anim_resume_by_path: HashMap::new(),
            manga_anim_preps: HashMap::new(),
            manga_anim_focus_since: None,
            manga_anim_placeholder_uploads: HashSet::new(),
            manga_anim_keyboard_nav_held: false,

            // Manga video controls fields
            manga_video_seeking: false,
            manga_video_seek_preview_fraction: None,
            manga_video_seek_last_requested_fraction: None,
            manga_video_seek_was_playing: false,
            manga_video_last_seek_sent: Instant::now(),
            manga_video_volume_dragging: false,
            manga_video_user_muted: None,
            manga_video_user_volume: None,

            // Single instance fields
            #[cfg(target_os = "windows")]
            file_receiver: None,
        };
        // The stash outlives the process: paths only, no pixels. Its window rectangle does too.
        viewer.load_stash_from_disk();
        viewer.load_stash_window_geometry();
        viewer.load_settings_window_geometry();
        viewer
    }
}

impl ImageViewer {
    pub(crate) const TITLE_BAR_HEIGHT: f32 = 32.0;

    pub(crate) const BREADCRUMB_BAR_HEIGHT: f32 = 30.0;

    pub(crate) const TOP_CONTROLS_HOTZONE_EXTRA: f32 = 18.0;

    /// Drawn window-button size in the title bar; `title_bar_buttons_pointer_zone` builds the
    /// non-drag strip from this and the spacing constants so it matches the cluster it protects.
    pub(crate) const TITLE_BAR_BUTTON_SIZE: egui::Vec2 = egui::vec2(32.0, 32.0);

    pub(crate) const TITLE_BAR_BUTTON_TRAILING_GAP: f32 = 2.0;

    pub(crate) const TITLE_BAR_BUTTON_LEAD_PADDING: f32 = 5.0;

    pub(crate) const BOTTOM_RIGHT_OVERLAY_MARGIN: f32 = 16.0;

    pub(crate) const BOTTOM_RIGHT_OVERLAY_SCROLLBAR_PADDING: f32 = 35.0;

    pub(crate) const MANGA_HUD_PANEL_WIDTH: f32 = 224.0;

    /// Lucide box for transport icons: the SVG grid is 24px, so 16px keeps stroke weight in line with the drawn glyphs.
    pub(crate) const VIDEO_LUCIDE_ICON_SIZE: f32 = 16.0;

    pub(crate) const MANGA_HUD_PANEL_HEIGHT: f32 = 32.0;

    pub(crate) const MANGA_HUD_PANEL_INNER_WIDTH: f32 = 208.0;

    pub(crate) const MANGA_HUD_PANEL_INNER_HEIGHT: f32 = 24.0;

    pub(crate) const MANGA_HUD_PANEL_VERTICAL_STEP: f32 = 48.0;

    pub(crate) const MANGA_UPLOAD_BATCH_BASE: usize = 6;

    pub(crate) const MANGA_UPLOAD_BATCH_MIN: usize = 3;

    pub(crate) const MANGA_UPLOAD_BATCH_MAX: usize = 20;

    pub(crate) const MANGA_DECODED_MAILBOX_MAX_ITEMS: usize = 64;

    /// Byte budget for queued-but-not-yet-uploaded pixels. The item cap alone let 64 full-size
    /// payloads sit in RAM (~1.6 GiB at the decode ceiling); the visible band is never pruned.
    pub(crate) const MANGA_DECODED_MAILBOX_MAX_BYTES: usize = 512 * 1024 * 1024;

    /// Upload wall time above which the diag forensics line names the file.
    pub(crate) const MANGA_UPLOAD_FORENSICS_MS: u128 = 32;

    pub(crate) const MANGA_UPLOAD_P95_SOFT_BUDGET_MS: f32 = 4.5;

    pub(crate) const MANGA_UPLOAD_P95_HARD_BUDGET_MS: f32 = 7.5;

    pub(crate) const MANGA_LARGE_TEXTURE_BYTES: usize = 2 * 1024 * 1024;

    pub(crate) const MANGA_VIRTUALIZATION_AUTO_RTREE_MIN_ITEMS: usize = 2048;

    pub(crate) const MANGA_CACHE_MIN_ENTRIES: usize = 64;

    pub(crate) const SOLO_FULLSCREEN_PRELOAD_NEUTRAL_DEPTH: usize = 6;

    pub(crate) const SOLO_FULLSCREEN_PRELOAD_MOMENTUM_DEPTH: usize = 12;

    pub(crate) const SOLO_FULLSCREEN_TEXTURE_READY_NEUTRAL_DEPTH: usize = 2;

    pub(crate) const SOLO_FULLSCREEN_TEXTURE_READY_MOMENTUM_DEPTH: usize = 4;

    pub(crate) const SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES: usize = 8;

    /// GPU bytes the texture-ready neighbour cache may hold. Entry count alone let eight
    /// full-size RAW textures (~162 MiB each) pin over a gigabyte of VRAM while browsing.
    pub(crate) const SOLO_IMAGE_TEXTURE_CACHE_BUDGET_BYTES: usize = 768 * 1024 * 1024;

    pub(crate) const SOLO_PRELOAD_MOMENTUM_LINGER: Duration = Duration::from_millis(1200);

    pub(crate) const MANGA_DYNAMIC_TARGET_MIN_SIDE: u32 = 192;

    pub(crate) const MANGA_DYNAMIC_TARGET_OVERSCAN: f32 = 1.35;

    pub(crate) const MANGA_MASONRY_DYNAMIC_TARGET_DENSE_MIN_SIDE: u32 = 64;

    pub(crate) const MANGA_MASONRY_DYNAMIC_TARGET_MIN_SIDE: u32 = 96;

    pub(crate) const MANGA_MASONRY_ZOOM_QUALITY_BASELINE_SCALE: f32 = 1.08;

    pub(crate) const MANGA_TEXTURE_UPGRADE_MIN_DELTA_SIDE: u32 = 64;

    pub(crate) const MANGA_TEXTURE_UPGRADE_MIN_RATIO: f32 = 1.12;

    pub(crate) const MANGA_TEXTURE_UPGRADE_MASONRY_MIN_DELTA_SIDE: u32 = 96;

    pub(crate) const MANGA_TEXTURE_UPGRADE_MASONRY_MIN_RATIO: f32 = 1.24;

    pub(crate) const AUDIO_TRACK_SWITCH_DELAY: Duration = Duration::from_millis(90);

    /// Lifetime of the transient notice a failed track switch or runtime bus error raises.
    pub(crate) const VIDEO_NOTICE_DURATION: Duration = Duration::from_secs(4);

    pub(crate) const MANGA_WHEEL_NAV_GRACE_MS: u64 = 150;

    pub(crate) const MANGA_SETTLE_DEBOUNCE_MS: u64 = 600;

    pub(crate) const MASONRY_QUALITY_REFINE_SETTLE_MS: u64 = Self::MANGA_SETTLE_DEBOUNCE_MS;

    pub(crate) const MASONRY_QUALITY_REFINE_MAX_FRAMES: u8 = 12;

    pub(crate) const MANGA_TTV_SAMPLE_CAP: usize = 240;

    pub(crate) const MANGA_TTV_PENDING_MAX_AGE: Duration = Duration::from_secs(30);

    pub(crate) const MANGA_PLACEHOLDER_STALL_RETRY_MS: u64 = 900;

    pub(crate) const MANGA_STRIP_PLAYBACK_PRELOAD_INTERVAL_MS: u64 = 120;

    /// Preload-pass pacing while the viewport moves: the pass discovers tiles the previous window
    /// missed, so it runs per frame during a fling (the screen-priority queue keeps the order).
    pub(crate) const MANGA_NAV_PRELOAD_INTERVAL: Duration = Duration::from_millis(16);

    /// Pump pacing when nothing is in flight but visible items are still unsatisfied.
    pub(crate) const MANGA_DEMAND_PUMP_INTERVAL: Duration = Duration::from_millis(100);

    /// A visible tile with no texture is only repaired after being missing this long.
    pub(crate) const MANGA_TEXTURE_MISS_HEAL_AFTER: Duration = Duration::from_millis(1500);

    /// Placeholder spinners only start once a tile has been pending this long.
    pub(crate) const MANGA_PLACEHOLDER_SPINNER_AFTER: Duration = Duration::from_millis(300);

    /// Animated spinners allowed per frame: a screen of them must not cost the frame rate.
    pub(crate) const MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME: usize = 64;

    /// Maximum lazy vertical tile GPU uploads permitted per frame.
    pub(crate) const MANGA_TILE_UPLOAD_MAX_PER_FRAME: usize = 4;

    /// Extra vertical tiles to prefetch above and below the visible viewport.
    pub(crate) const MANGA_TILE_PREFETCH_MARGIN: usize = 1;

    /// Viewport-height multiplier beyond which tiled GPU handles are evicted (`slot.gpu = None`).
    pub(crate) const MANGA_TILE_EVICT_VIEWPORT_PADDING: f32 = 2.0;

    pub(crate) const MANGA_PLACEHOLDER_SPINNER_REPAINT: Duration = Duration::from_millis(16);

    /// Repairs allowed per index per window; a broken file settles instead of spinning the pump.
    pub(crate) const MANGA_TEXTURE_HEAL_MAX: u32 = 3;

    pub(crate) const MANGA_TEXTURE_HEAL_WINDOW: Duration = Duration::from_secs(30);

    /// In-flight loader work older than this is force-cleared so it cannot block the visible set.
    pub(crate) const MANGA_STALE_INFLIGHT_LIMIT: Duration = Duration::from_secs(10);

    /// Stale scan pacing: participant maps are loader-backed, so never scan every frame.
    pub(crate) const MANGA_STALE_SCAN_INTERVAL: Duration = Duration::from_millis(500);

    /// An in-flight focused-video load older than this is abandoned so a coordinator/gst wedge
    /// cannot gate hover autoplay for that tile for the rest of the session.
    pub(crate) const MANGA_VIDEO_LOAD_STALE_AFTER: Duration = Duration::from_secs(12);

    /// Failed-video memo lifetime; the tile retries after this instead of failing for the session.
    pub(crate) const MANGA_VIDEO_FAILED_COOLDOWN: Duration = Duration::from_secs(30);

    /// How often unloadable-media marks are re-stamped: the X card must clear when the file is fixed, but a broken file must not cost a `stat` every frame.
    pub(crate) const UNLOADABLE_STAMP_RECHECK: Duration = Duration::from_secs(5);

    /// One "control queue refused play" diag line per this interval.
    pub(crate) const MANGA_VIDEO_PLAY_REFUSED_LOG_INTERVAL: Duration = Duration::from_secs(1);

    /// Max paused/live manga video textures & GPU surfaces kept resident across offscreen scrolling before LRU eviction.
    pub(crate) const MANGA_MAX_RESIDENT_VIDEO_TEXTURES: usize = 24;

    pub(crate) const MANGA_STRIP_PLAYBACK_BACKGROUND_TICK_MS: u64 = 80;

    pub(crate) const MANGA_PAGE_NAV_REPEAT_INITIAL_DELAY_MS: u64 = 260;

    pub(crate) const MANGA_PAGE_NAV_REPEAT_INTERVAL_MS: u64 = 45;

    pub(crate) const VIDEO_RESUME_MIN_SECONDS: f64 = 0.25;

    pub(crate) const VIDEO_RESUME_SEEK_EPSILON_SECONDS: f64 = 0.50;

    pub(crate) const FPS_IDLE_RESET_AFTER_MS: u64 = 350;

    pub(crate) const FOLDER_PLACEHOLDER_STAMP_CACHE_TTL: Duration = Duration::from_secs(2);

    pub(crate) const FOLDER_PLACEHOLDER_PREVIEW_SCAN_PENDING_SOFT_LIMIT: usize = 32;

    pub(crate) const FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_SOFT_LIMIT: usize = 48;

    pub(crate) const FOLDER_PLACEHOLDER_THUMBNAIL_UPLOADS_PER_FRAME: usize = 2;

    pub(crate) const FOLDER_PLACEHOLDER_PREVIEW_SCAN_PENDING_SOFT_LIMIT_NAV: usize = 16;

    pub(crate) const FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_SOFT_LIMIT_NAV: usize = 24;

    /// A painted card re-touches its thumbnail every frame; this much idle means it scrolled off.
    pub(crate) const FOLDER_PLACEHOLDER_THUMBNAIL_VISIBLE_TTL: Duration =
        Duration::from_millis(200);

    /// Off screen for this long is far enough away to drop the pending decode; the card is
    /// re-requested when painted again, so the cost is one later decode, not a missing thumbnail.
    pub(crate) const FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_DROP_AFTER: Duration =
        Duration::from_millis(1500);

    pub(crate) const FOLDER_NAVIGATION_HISTORY_MAX_ENTRIES: usize = 256;

    pub(crate) const FOLDER_NAVIGATION_BACK_POPUP_MAX_ITEMS: usize = 10;

    pub(crate) const FOLDER_NAVIGATION_BACK_POPUP_MAX_DEPTH: usize = 3;

    pub(crate) const FOLDER_NAVIGATION_BACK_POPUP_HOVER_GRACE: Duration =
        Duration::from_millis(220);

    pub(crate) const ANIMATED_IMAGE_CUSTOM_DEFAULT_FPS: u32 = 30;

    pub(crate) const ANIMATED_GIF_CUSTOM_DEFAULT_FPS: u32 = 12;

    pub(crate) const ANIMATED_IMAGE_CUSTOM_MAX_FPS: u32 = 240;

    pub(crate) const MEDIA_SLIDER_WHEEL_GUARD_DURATION: Duration = Duration::from_millis(500);

    pub(crate) fn folder_navigation_ui_enabled(&self) -> bool {
        self.mode().is_strip()
    }

    pub(crate) fn folder_placeholder_preview_scan_pending_soft_limit(&self) -> usize {
        if self.folder_placeholder_heavy_work_deferred() {
            Self::FOLDER_PLACEHOLDER_PREVIEW_SCAN_PENDING_SOFT_LIMIT_NAV
        } else {
            Self::FOLDER_PLACEHOLDER_PREVIEW_SCAN_PENDING_SOFT_LIMIT
        }
    }

    pub(crate) fn folder_placeholder_thumbnail_pending_soft_limit(&self) -> usize {
        if self.folder_placeholder_heavy_work_deferred() {
            Self::FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_SOFT_LIMIT_NAV
        } else {
            Self::FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_SOFT_LIMIT
        }
    }

    pub(crate) fn top_controls_visible_height(&self) -> f32 {
        Self::TITLE_BAR_HEIGHT
            + if self.folder_navigation_ui_enabled() && self.show_breadcrumb_bar {
                Self::BREADCRUMB_BAR_HEIGHT
            } else {
                0.0
            }
    }

    pub(crate) fn top_controls_hotzone_height(&self) -> f32 {
        self.top_controls_visible_height() + Self::TOP_CONTROLS_HOTZONE_EXTRA
    }

    pub(crate) fn set_current_index_clamped(&mut self, index: usize) {
        if self.image_list.is_empty() {
            self.current_index = 0;
            return;
        }

        let clamped = index.min(self.image_list.len().saturating_sub(1));
        self.current_index = clamped;
    }
}

impl Drop for ImageViewer {
    fn drop(&mut self) {
        self.should_exit = true;
        self.cancel_floating_zoom_stage_immediately();
        #[cfg(target_os = "windows")]
        {
            self.zoom_stage_window = None;
            crate::windows_zoom_stage::clear_egui_ctx();
        }
        if self.settings.save_due_at.take().is_some() {
            self.config.save();
        }
        if self.pending_idle_config_sync {
            self.pending_idle_config_sync = false;
            self.config.sync_disk_file_with_template();
        }

        #[cfg(target_os = "windows")]
        if self.main_hwnd != 0 {
            crate::windows_env::remove_scale_change_guard(
                self.main_hwnd as winapi::shared::windef::HWND,
            );
            self.main_hwnd = 0;
        }
    }
}
pub(crate) use app_loop::*;
pub(crate) use bootstrap::*;
