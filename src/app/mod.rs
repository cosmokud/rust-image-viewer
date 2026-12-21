//! Application state and the pieces that must stay private to it.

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
/// On Windows the presented swapchain surface keeps the old client size until the next frame's
/// `ResizeBuffers`. Painting the swap for the old client and letting the desktop compositor
/// scale it into the new one is the stretch that was visible on next/previous navigation. The
/// media is drawn full-client in the old surface instead, so the compositor's non-uniform scale
/// into the new client lands on the target aspect exactly; the native rectangle is written
/// before Present so no composition shows the frame at the old rectangle. No extra frame, no CPU
/// rescale of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingResizePreDistortFrame {
    pub(crate) old_client_size_pt: egui::Vec2,
    pub(crate) target_client_size_pt: egui::Vec2,
}

/// Tolerance in points for matching the content rectangle against a pending layout target.
pub(crate) const FLOATING_LAYOUT_SIZE_TOLERANCE_PT: f32 = 2.0;
/// Bounded fallback for `pending_floating_layout` when the target size never lands.
///
/// Kept below the 150ms transition-cloak cap so a timeout reveal has already applied the
/// floating fit before the cloak can drop.
pub(crate) const PENDING_FLOATING_LAYOUT_TIMEOUT: Duration = Duration::from_millis(120);
/// Bounded fallback for `pending_fullscreen_layout` when the target rect never lands.
///
/// Kept below the 150ms transition-cloak cap so a timeout reveal has already applied the
/// fullscreen fit before the cloak can drop.
pub(crate) const PENDING_FULLSCREEN_LAYOUT_TIMEOUT: Duration = Duration::from_millis(120);

/// A floating layout waiting for the window to reach its target size before the zoom changes.
///
/// Leaving fullscreen keeps the fullscreen zoom/render while the window shrinks: only once the
/// content rectangle matches the placement made for the floating layout (or the bounded fallback
/// expires) does the zoom switch to the floating fit (or stay untouched when `reset_fit` is
/// false, which is what `fullscreen_reset_fit_on_mode_switch = false` preserves).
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
    /// Armed by a Strip -> Floating exit, whose fullscreen-fit frame must survive the swap's
    /// async media completion until the window reaches the floating target size.
    pub(crate) from_strip_exit: bool,
    /// Fullscreen fit bounds captured when a Strip -> Floating exit armed the layout, so a
    /// later same-item dimension update fits against the fullscreen size while the window is
    /// still shrinking to the floating target.
    pub(crate) fullscreen_bounds: Option<egui::Vec2>,
}

/// The `#1` floating window's view captured when fullscreen is entered, so leaving fullscreen
/// returns to the live floating state instead of the fullscreen camera or a stale corner.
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
    /// Cropped region `(x, y, width, height)` of the captured frame to show instead of the
    /// whole frame: the solo media quad of a Fullscreen → Floating shrink, in physical pixels.
    /// `None` shows the whole frame aspect-fit (Floating → Fullscreen and every other placement).
    pub(crate) source_crop: Option<(i32, i32, i32, i32)>,
}

/// Screenshot delivered asynchronously by `egui::Context::request_screenshot`.
#[cfg(target_os = "windows")]
pub(crate) struct PendingTransitionScreenshot {
    pub(crate) generation: u64,
    pub(crate) rect: crate::window_geometry::Rect,
    pub(crate) image: std::sync::Arc<egui::ColorImage>,
    /// Cropped region `(x, y, width, height)` of `image` to stand over a Fullscreen → Floating
    /// shrink; `None` stands the whole frame over the placement.
    pub(crate) source_crop: Option<(i32, i32, i32, i32)>,
}

/// A transition screenshot request still in flight: the generation its delivery will carry and
/// the placement and frame size it was asked for, so wait frames keep the request alive instead
/// of replacing it before the renderer can hand it back.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TransitionCoverRequest {
    pub(crate) generation: u64,
    pub(crate) rect: crate::window_geometry::Rect,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

/// Application state
pub(crate) struct ImageViewer {
    /// Current loaded image
    pub(crate) image: Option<LoadedImage>,
    /// Texture handle for the current frame
    pub(crate) texture: Option<egui::TextureHandle>,
    /// Dimensions corresponding to the current `texture`.
    /// Used to keep showing the last image frame while replacement media is loading.
    pub(crate) image_texture_dims: Option<(u32, u32)>,
    /// Draw-path memo for `current_image_cached_dimensions`: that cache lookup can land behind
    /// the metadata-cache writer (file opens, redb commit, fsync), which froze the frame loop
    /// while the disk was saturated. Keyed on every input it depends on, so a change misses.
    pub(crate) image_cached_dims_memo: Cell<Option<ImageCachedDimsMemo>>,
    /// Whether the current static image texture was uploaded with mipmaps enabled.
    /// Used to trigger a one-time quality upgrade when users zoom out after initial load.
    pub(crate) image_texture_mipmap_enabled: bool,
    /// Current texture frame index (for animation detection)
    pub(crate) texture_frame: usize,
    /// List of images in the current directory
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
    /// Path associated with `pending_media_directory_scan`.
    pub(crate) pending_media_directory_target: Option<PathBuf>,
    /// Purpose of the in-flight async directory scan.
    pub(crate) pending_media_directory_scan_kind: Option<PendingMediaDirectoryScanKind>,
    /// Start time for the in-flight async directory scan.
    pub(crate) pending_media_directory_started_at: Option<Instant>,
    /// Pending async folder jump from a folder card/breadcrumb in Gallery or Masonry.
    pub(crate) pending_folder_navigation: Option<PendingFolderNavigation>,
    /// Next/previous/first/last navigation requested before the initial directory list has
    /// resolved; replayed as soon as the scan applies so startup input never gets dropped.
    pub(crate) pending_solo_navigation: Option<SoloPendingNavigation>,
    /// Monotonic request id for non-blocking solo media loads.
    pub(crate) next_media_load_request_id: u64,
    /// Latest-only non-blocking solo media load coordinator.
    pub(crate) media_load_coordinator: MediaLoadCoordinator,
    /// Latest-only background probe worker for floating/fullscreen navigation windows.
    pub(crate) solo_probe_coordinator: SoloProbeCoordinator,
    /// Active non-blocking media load (if any).
    pub(crate) pending_media_load: Option<PendingMediaLoad>,
    /// Startup image prewarm receiver adopted for the active pending image load.
    pub(crate) startup_prewarm_rx: Option<StartupPrewarmReceiver>,
    /// Monotonic request id for async manga-focused video startup.
    pub(crate) next_manga_video_load_request_id: u64,
    /// Latest-only coordinator for async manga-focused video startup.
    pub(crate) manga_video_load_coordinator: MangaFocusedVideoLoadCoordinator,
    /// Active async manga-focused video startup request.
    pub(crate) pending_manga_video_load: Option<PendingMangaFocusedVideoLoad>,
    /// Current image index in the list
    pub(crate) current_index: usize,
    /// File paths explicitly marked by the user for bulk actions.
    pub(crate) marked_files: HashSet<PathBuf>,
    /// File paths currently prepared on the shell clipboard for cut/copy paste.
    pub(crate) prepared_clipboard_paths: HashMap<PathBuf, FileClipboardOperation>,
    /// Pointer-anchored file actions context menu state.
    pub(crate) file_action_menu: Option<FileContextMenuState>,
    /// Pointer-anchored menu for the text on the chrome bar (title and breadcrumbs).
    pub(crate) chrome_text_menu: Option<ChromeTextMenuState>,
    /// Title bar text the bar's own bookkeeping has selected, kept here because egui drops its
    /// highlight on the next press; `Copy` reads this.
    pub(crate) title_bar_selection: Option<ChromeTextSelection>,
    /// Position of the primary press in flight on bar text, if one is down.
    pub(crate) title_bar_press: Option<egui::Pos2>,
    /// Font the bar draws its text in, for turning pointer positions into character indices.
    pub(crate) title_bar_font: Option<egui::FontId>,
    /// Title bar text as last drawn, so a selection can be measured and repainted under it.
    pub(crate) title_bar_text_segments: Vec<ChromeTextSegment>,
    /// File whose "Open with" picker waits for the fullscreen exit that precedes it, and the
    /// frames it may still wait before being shown anyway.
    pub(crate) pending_open_with_path: Option<(PathBuf, u8)>,
    /// Rename dialog state for single-file or bulk rename operations.
    pub(crate) rename_overlay: Option<RenameOverlayState>,
    /// Frames left to re-center the detached delete window while its native window appears.
    pub(crate) delete_dialog_place_frames: u8,
    /// Same, for the detached rename window.
    pub(crate) rename_dialog_place_frames: u8,
    /// The detached View Metadata window, when it is open.
    pub(crate) metadata_viewer: Option<MetadataViewerState>,
    /// File mutations that can still be undone, oldest first. RAM only.
    pub(crate) undo_history: Vec<HistoryAction>,
    /// Mutations undone and waiting to be redone, oldest first.
    pub(crate) redo_history: Vec<HistoryAction>,
    /// The undo/redo confirmation waiting for the user, if any.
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
    /// Display and outer rectangle (physical pixels) the viewer was closed on, captured while it
    /// was still on screen. The parked window stands beside the desktop, so the display the OS
    /// reports for it is the neighbour's: reopening the viewer from the Stash measured its
    /// fullscreen rectangle there and brought the window back on the second monitor.
    pub(crate) parked_display: Option<crate::window_geometry::Display>,
    pub(crate) parked_viewer_rect: Option<crate::window_geometry::Rect>,
    /// Rectangle (physical pixels) a reopened viewer is being put back at, and the frames it is
    /// still asserted for. Coming back from the parked position crosses displays, and the OS
    /// answers that move with a DPI adjustment that rewrites the rectangle the window was just
    /// given: a window reopened into a fullscreen rectangle came back at its old size in the
    /// new display's corner.
    pub(crate) viewer_place_rect: Option<crate::window_geometry::Rect>,
    pub(crate) viewer_place_frames: u8,
    /// Set when the viewer comes back at that remembered size: the next floating layout fits the
    /// media into the window instead of resizing the window to the media.
    pub(crate) restore_viewer_size_pending: bool,
    /// The exact fullscreen camera the viewer was closed at, together with the file it belonged
    /// to: reopening that file from the Stash must come back to this view, not to a fresh fit.
    pub(crate) parked_fullscreen_view: Option<(PathBuf, FullscreenViewState)>,
    /// Set while that camera waits to be re-applied once the reopened file has loaded.
    pub(crate) restore_parked_fullscreen_view_pending: bool,
    /// Active Ctrl+drag marquee selection used to mark multiple files in strip/masonry mode.
    pub(crate) mark_selection_box: Option<MarkSelectionBoxState>,
    /// Delete-confirmation target for a single-file action.
    pub(crate) pending_single_delete_target: Option<PathBuf>,
    /// Delete-confirmation target for marked-file actions.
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
    /// Cached thumbnail textures used by delete/rename dialogs.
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
    /// Files known to be undrawable (folder-card and dialog thumbnails, solo neighbours),
    /// pinned to the file shape that failed. Kept apart from any retry backoff: an entry here
    /// means "do not decode this again until the file changes".
    pub(crate) unloadable_files: HashMap<PathBuf, Option<FileStamp>>,
    /// Screen-prioritized folder-placeholder thumbnail queue, shared with its workers.
    ///
    /// The draw path re-keys every card it paints to the top band, so a card that is on screen
    /// never waits behind thumbnails the viewport scrolled past.
    pub(crate) folder_placeholder_thumbnail_scheduler:
        Arc<crate::work_queue::WorkQueue<PathBuf, FolderPlaceholderThumbnailLoadRequest>>,
    /// Worker-thread completion channel for folder-placeholder thumbnails.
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
    /// Current zoom level (1.0 = 100%)
    pub(crate) zoom: f32,
    /// Target zoom for smooth animation in floating mode
    pub(crate) zoom_target: f32,
    /// Zoom velocity for critically-damped spring animation
    pub(crate) zoom_velocity: f32,
    /// Number of 90° clockwise rotations applied to the current loaded image (0-3).
    pub(crate) current_rotation_steps: u8,
    /// Current arbitrary fullscreen image rotation in degrees.
    pub(crate) precise_rotation_degrees: f32,
    /// Target arbitrary fullscreen image rotation in degrees.
    pub(crate) precise_rotation_target_degrees: f32,
    /// Velocity for smooth fullscreen precise-rotation animation.
    pub(crate) precise_rotation_velocity: f32,
    /// Whether the current solo media is mirrored horizontally.
    pub(crate) flip_horizontal: bool,
    /// Whether the current solo media is mirrored vertically.
    pub(crate) flip_vertical: bool,
    /// Image offset for panning
    pub(crate) offset: egui::Vec2,
    /// Whether we're currently panning/dragging window
    pub(crate) is_panning: bool,
    /// Last mouse position for panning
    pub(crate) last_mouse_pos: Option<egui::Pos2>,
    /// Last physical screen cursor position (`GetCursorPos` units) for Phase 2 floating image pan.
    /// Allows smooth, zero-jump panning even when handed off from the layered zoom stage or when
    /// the cursor moves outside `main_hwnd` without Win32 mouse capture.
    pub(crate) pan_last_cursor_phys: Option<egui::Pos2>,
    /// Which pointer button started the current pan/window drag (if any).
    /// Once held, that button alone keeps the drag alive: egui drops the pointer
    /// (`hover_pos()` becomes `None`) as soon as the cursor leaves the window, which
    /// used to end a floating-window drag the moment the window lagged behind the cursor.
    pub(crate) pan_drag_button: Option<egui::PointerButton>,
    /// Drag detent latched on press (window move vs in-window image pan), so the
    /// roll-over that makes the window lag can never flip the drag mode mid-drag.
    pub(crate) pan_drag_moves_window: bool,
    /// Last observed pointer hover position, used for cursor-idle detection.
    pub(crate) last_pointer_hover_pos: Option<egui::Pos2>,
    /// Time of the most recent pointer move/click/wheel event.
    pub(crate) last_pointer_activity_at: Instant,
    /// Configuration
    pub(crate) config: Config,
    /// One-shot deferred preset-file repair for fast startup.
    pub(crate) pending_idle_config_sync: bool,
    /// Current presentation mode plus the latches its transitions set.
    pub(crate) mode_state: ModeState,
    /// Whether to show the control bar
    pub(crate) show_controls: bool,
    /// Whether to show the breadcrumb address bar under the title bar.
    pub(crate) show_breadcrumb_bar: bool,
    /// Folder traversal history for breadcrumb back/forward navigation.
    pub(crate) folder_navigation_history: Vec<PathBuf>,
    /// Active index into `folder_navigation_history` for Explorer-like traversal.
    pub(crate) folder_navigation_history_index: Option<usize>,
    /// Grace timeout for closing the back-history hover popup while transitioning pointer focus.
    pub(crate) breadcrumb_back_history_popup_hover_deadline: Option<Instant>,
    /// Path whose breadcrumb separator currently owns the child-folder popup.
    pub(crate) breadcrumb_child_popup_path: Option<PathBuf>,
    /// Whether the breadcrumb bar is currently an editable path field.
    pub(crate) breadcrumb_edit_active: bool,
    /// Text held by the editable path field.
    pub(crate) breadcrumb_edit_text: String,
    /// One-shot focus (with everything selected) for the path field, set when editing starts.
    pub(crate) breadcrumb_edit_focus_requested: bool,
    /// Time when controls were last shown
    pub(crate) controls_show_time: Instant,
    /// Error message to display
    pub(crate) error_message: Option<String>,
    /// Last rendered solo error card rect (blocks pan/window-drag/zoom while selecting error text)
    pub(crate) solo_error_panel_rect: Option<egui::Rect>,
    /// Brief feedback deadline after clicking "Copy" on the solo error card
    pub(crate) solo_error_copied_until: Option<Instant>,
    /// Whether we should apply post-load layout logic next frame
    pub(crate) image_changed: bool,
    /// For videos, dimensions may be unknown until the first decoded frame.
    /// When true, we retry applying the appropriate layout once dimensions become available.
    pub(crate) pending_media_layout: bool,
    /// When `pending_fullscreen_layout` was armed, for its bounded fallback.
    pub(crate) pending_fullscreen_layout_armed_at: Option<Instant>,
    /// A floating layout waiting for the window to reach its target size before the zoom changes.
    pub(crate) pending_floating_layout: Option<PendingFloatingLayout>,
    /// Media display dimensions the current `from_strip_exit` pending layout was armed for.
    pub(crate) strip_exit_placeholder_dims: Option<(u32, u32)>,
    /// The fullscreen window was carried to another display and its camera still belongs to the
    /// one it came from: fit it once the new rectangle has landed.
    pub(crate) pending_display_refit: bool,
    /// The display the fullscreen viewer is on, to tell when it has been carried to another one.
    pub(crate) fullscreen_display_origin: Option<(i32, i32)>,
    /// Screen size
    pub(crate) screen_size: egui::Vec2,
    /// Last `pixels_per_point` a frame ran at; a change means a display scale change.
    pub(crate) last_ppp: f32,
    /// Native window handle of the main window (0 until the window exists).
    pub(crate) main_hwnd: isize,
    /// Last valid monitor size reported by the viewport.
    pub(crate) last_known_monitor_size: egui::Vec2,
    /// Request to exit
    pub(crate) should_exit: bool,
    /// Request fullscreen toggle
    pub(crate) toggle_fullscreen: bool,
    /// Force the next fullscreen toggle to use the manual borderless path even when
    /// native maximize/restore transitions are enabled.
    pub(crate) toggle_fullscreen_force_borderless: bool,
    /// True when fullscreen toggle was requested by the title-bar maximize/restore button.
    pub(crate) toggle_fullscreen_from_titlebar: bool,
    /// Request minimize
    pub(crate) request_minimize: bool,
    /// Request native maximize (`Some(true)`) or restore (`Some(false)`) for the root window.
    pub(crate) request_native_maximize: Option<bool>,
    /// Window's physical outer rect before a native maximize: restore lands the window back on
    /// the display it came from, not on the one the OS thinks is current.
    pub(crate) maximize_restore_anchor: Option<crate::window_geometry::Rect>,
    /// The scale guard restored the window's physical size in this frame: the position rules
    /// stand aside until the restored rect has reached the viewport.
    pub(crate) scale_restore_in_flight: bool,

    /// Maximum supported texture side for the active GPU backend.
    /// Used to prevent crashes when attempting to upload oversized images.
    pub(crate) max_texture_side: u32,
    /// Shared egui-wgpu render state for custom WGSL scaling/video shaders (`None` in headless tests).
    pub(crate) wgpu_render_state: Option<eframe::egui_wgpu::RenderState>,
    /// True during the frame in which `self.texture` was created or updated in-place via `.set()`.
    pub(crate) solo_texture_updated_this_frame: bool,
    /// Manga item indices whose animated texture was updated in-place via `.set()` this frame.
    pub(crate) manga_anim_updated_this_frame: HashSet<usize>,

    /// Apply startup window mode (floating/fullscreen) exactly once.
    pub(crate) startup_window_mode_applied: bool,

    /// Pending native window title update (e.g., when switching media).
    pub(crate) pending_window_title: Option<String>,
    /// Current resize direction
    pub(crate) resize_direction: ResizeDirection,
    /// Whether we're currently resizing
    pub(crate) is_resizing: bool,
    /// Image index at the moment we entered fullscreen (used to detect next/prev navigation)
    pub(crate) saved_fullscreen_entry_index: Option<usize>,
    /// Fullscreen transition animation progress (0.0 = floating, 1.0 = fullscreen)
    pub(crate) fullscreen_transition: f32,
    /// Fullscreen transition target (0.0 or 1.0)
    pub(crate) fullscreen_transition_target: f32,
    /// Whether the image was rotated and needs layout update
    pub(crate) image_rotated: bool,
    /// Pending window resize to apply after a frame delay (to prevent flash on fullscreen exit)
    pub(crate) pending_window_resize: Option<(egui::Vec2, egui::Pos2, u8)>,
    /// A whole-rectangle placement waiting for the end of the frame.
    ///
    /// The window is placed last thing in the frame: an area the window gains before it has a
    /// frame of its own to show is the desktop until the frame is painted.
    #[cfg(target_os = "windows")]
    pub(crate) pending_viewer_rect: Option<crate::window_geometry::Rect>,
    /// Set for the one frame a floating media swap changes the window size: the frame is painted
    /// full-client for the new rectangle and the native placement is written before Present so
    /// the compositor never scales a frame drawn for the old client.
    pub(crate) floating_resize_pre_distort_frame: Option<FloatingResizePreDistortFrame>,
    /// The frame the app painted last, kept to stand over a resize that covers a display.
    pub(crate) transition_cover: Option<TransitionCover>,
    /// Screenshot delivered asynchronously by `egui::Context::request_screenshot` for `transition_cover`.
    #[cfg(target_os = "windows")]
    pub(crate) pending_transition_screenshot:
        std::sync::Arc<parking_lot::Mutex<Option<PendingTransitionScreenshot>>>,
    /// Monotonic generation of the latest transition screenshot request; deliveries whose
    /// generation no longer matches are discarded.
    #[cfg(target_os = "windows")]
    pub(crate) transition_cover_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Frames spent waiting for that frame to arrive before the resize goes ahead without it.
    pub(crate) transition_cover_waits: u8,
    /// The screenshot request the cover wait is still waiting on, kept across wait frames so its
    /// delivery is not discarded before the renderer can return it.
    #[cfg(target_os = "windows")]
    pub(crate) transition_cover_request: Option<TransitionCoverRequest>,
    /// The next placement shows another mode, and is covered even if it stays inside the window's
    /// own display area: switching modes resizes the window, and a resize empties it either way.
    pub(crate) cover_next_placement: bool,
    /// Largest inner size a floating window may take when the next/previous file is laid out:
    /// the first opened file's size, replaced by the size the user resizes the window to.
    pub(crate) floating_size_cap: Option<egui::Vec2>,
    /// Where the floating window last stood, so a next/previous layout can keep it there
    /// instead of re-centring it (and so a fullscreen exit comes back to it).
    pub(crate) floating_window_position: Option<egui::Pos2>,
    /// Outer centre of the floating window in physical pixels: next/previous and fullscreen
    /// exits anchor the window's centre here instead of its top-left corner.
    pub(crate) floating_window_centre_physical: Option<egui::Pos2>,
    /// Exact `#1` floating state captured on entering fullscreen from floating solo.
    pub(crate) floating_transition_snapshot: Option<FloatingTransitionSnapshot>,
    /// Floating zoom/pan captured for the next fullscreen entry layout.
    pub(crate) pending_floating_fullscreen_view_state: Option<FloatingFullscreenViewState>,

    /// Per-image view state cache for fullscreen mode.
    /// Maps image paths to their saved view states (zoom, pan, rotation, flip).
    /// Only active in fullscreen mode; cleared when exiting fullscreen.
    pub(crate) fullscreen_view_states: HashMap<PathBuf, FullscreenViewState>,
    /// True when the current fullscreen solo-media view was explicitly changed by the user.
    /// Default fit-to-screen transitions keep this false so next/previous only restore real
    /// pan/zoom/rotation memories instead of whatever transform happened to be visible.
    pub(crate) current_fullscreen_view_has_memory: bool,

    /// One-shot fullscreen-fit override for strip or masonry quick-open into solo fullscreen.
    /// These transitions should start from the usual fit-to-screen layout instead of reviving
    /// an older cached fullscreen zoom or pan state for the target file.
    pub(crate) strip_open_force_fit_path: Option<PathBuf>,

    // ============ VIDEO-SPECIFIC FIELDS ============
    /// Current video player (None if viewing an image)
    pub(crate) video_player: Option<VideoPlayer>,
    /// Path currently owned by `video_player` / `video_texture`.
    /// Video loads don't have a `LoadedImage`, so this is the authoritative
    /// solo-video identity during fullscreen/floating -> strip returns.
    pub(crate) current_video_path: Option<PathBuf>,
    /// Video texture for rendering RGBA / placeholder video frames
    pub(crate) video_texture: Option<egui::TextureHandle>,
    /// Active GPU video shader backend and dimensions (`VideoSurfaceKey::Solo`).
    pub(crate) solo_video_gpu_surface: Option<(crate::wgpu_shaders::GpuVideoSurfaceKind, u32, u32)>,
    /// Path that produced `video_texture` / `solo_video_gpu_surface`; prevents stale cross-video reuse.
    pub(crate) video_texture_source_path: Option<PathBuf>,
    /// Dimensions corresponding to the current `video_texture`.
    /// Used to keep showing the last frame while a new video is loading.
    pub(crate) video_texture_dims: Option<(u32, u32)>,
    /// Exact ASS/SSA overlay renderer (a standalone `assrender` micro-pipeline; the main
    /// playback pipeline is never involved).
    pub(crate) ass_overlay_renderer: AssOverlayRenderer,
    /// The uploaded exact-ASS overlay texture and the frame generation it came from.
    pub(crate) ass_overlay_texture: Option<(u64, egui::TextureHandle)>,
    /// Same, for the focused manga video tile.
    pub(crate) manga_ass_overlay_texture: Option<(u64, egui::TextureHandle)>,
    /// Current media type being displayed
    pub(crate) current_media_type: Option<MediaType>,
    /// Prefetched first-frame thumbnail used while a solo video is still warming up.
    pub(crate) pending_video_thumbnail_placeholder: Option<PendingVideoThumbnailPlaceholder>,
    /// One-shot placeholder to keep the currently visible strip item on screen
    /// while switching from strip mode back to solo mode.
    pub(crate) pending_mode_switch_placeholder: Option<ModeSwitchPlaceholder>,
    /// Live strip/grid video player being handed off directly to solo mode without cold restart.
    pub(crate) pending_solo_video_handoff: Option<PendingSoloVideoHandoff>,
    /// Request ID of a silent background full-res solo video upgrade (when a tile-scaled grid
    /// player was handed off immediately to solo mode).
    pub(crate) pending_solo_video_upgrade_request_id: Option<u64>,
    /// Live playhead shared with the worker preparing that upgrade.
    pub(crate) pending_solo_video_upgrade_sync: Option<Arc<SoloVideoUpgradeSync>>,
    /// Full-resolution player warmed off screen until it can replace the LQ one in a single frame.
    pub(crate) staged_solo_video_upgrade: Option<StagedSoloVideoUpgrade>,
    /// Re-dispatch budget for a staged upgrade whose lead the LQ playhead outran.
    pub(crate) solo_video_upgrade_reseek_attempts: u8,
    /// True while a previous solo-media texture is intentionally kept visible
    /// until a replacement load finishes.
    pub(crate) retained_media_placeholder_visible: bool,
    /// Defers zoom/pan reset while a retained solo-media placeholder is still visible.
    pub(crate) defer_media_view_reset: bool,
    /// Index allowed to reuse the pre-strip solo texture/video as a temporary fallback.
    /// This prevents stale fullscreen frames from showing on unrelated items while scrolling.
    pub(crate) strip_entry_placeholder_index: Option<usize>,
    /// Path paired with `strip_entry_placeholder_index`; guards against index reuse after
    /// list refreshes while returning from solo fullscreen.
    pub(crate) strip_entry_placeholder_path: Option<PathBuf>,
    /// Most recent reason why video playback is unavailable for the current solo video.
    /// When set, we keep preview/zoom active but block play attempts.
    pub(crate) video_playback_unavailable_reason: Option<String>,
    /// Expiration time for the transient "playback unavailable" popup overlay.
    pub(crate) video_playback_popup_until: Option<Instant>,
    /// Transient title/detail/expiry notice for a failed track switch or a runtime bus error.
    pub(crate) video_notice: Option<(String, String, Instant)>,
    /// Sidecars of the current video, scanned only when the subtitle popup opens.
    pub(crate) external_subtitle_cache: ExternalSubtitleCache,
    /// Rect of the audio/subtitle popup drawn last frame, so pointer over it never pans the image.
    pub(crate) video_track_popup_rect: Option<egui::Rect>,
    /// Whether to show video controls bar
    pub(crate) show_video_controls: bool,
    /// Time when video controls were last shown
    pub(crate) video_controls_show_time: Instant,
    /// Whether mouse is over the video controls bar
    pub(crate) mouse_over_video_controls: bool,
    /// Whether mouse is over the window control buttons (top-right).
    /// Used to prevent our custom window-drag handler from stealing clicks.
    pub(crate) mouse_over_window_buttons: bool,
    /// Whether the pointer is over selectable title-bar text (filename, resolution, zoom, etc.).
    /// Used to suppress drag/pan/double-click gestures while selecting/copying title text.
    pub(crate) mouse_over_title_text: bool,
    /// Whether the pointer is over the chrome bar itself (not over title text or a window
    /// button), in a mode where the bar drags the window. Filled by `draw_controls`, which runs
    /// before the input pass, so a press on the empty bar starts a window drag like a native
    /// title bar instead of doing nothing.
    pub(crate) mouse_over_title_bar_drag_handle: bool,
    /// Whether the title-bar FAB menu button or popup is active.
    /// Used to keep the title bar visible and block click-through into the main view.
    pub(crate) title_bar_menu_active: bool,
    /// Whether title-bar text is currently being drag-selected.
    /// This stays true even if the pointer leaves the title bar during the drag.
    pub(crate) title_text_dragging: bool,
    /// Whether user is dragging the seek bar
    pub(crate) is_seeking: bool,
    /// Seekbar fraction to display while dragging (prevents flicker)
    pub(crate) seek_preview_fraction: Option<f32>,
    /// Last fraction actually sent to the player during an active drag.
    pub(crate) seek_last_requested_fraction: Option<f32>,
    /// Rate-limit continuous seeks while dragging
    pub(crate) last_seek_sent_at: Instant,
    /// Whether the video was playing when a seek interaction started
    pub(crate) seek_was_playing: bool,
    /// Whether user is dragging the volume slider
    pub(crate) is_volume_dragging: bool,
    /// Smoothed visual value used to animate the volume slider thumb.
    pub(crate) volume_slider_visual: f32,
    /// Short guard window after wheel-adjusting FPS/volume sliders to avoid accidental
    /// main-view zoom when the pointer leaves the bar quickly.
    pub(crate) media_slider_wheel_guard_until: Option<Instant>,
    /// Deferred solo-video audio switch to reduce visible stutter on large files.
    pub(crate) pending_solo_audio_track_switch: Option<(Instant, usize, VideoAudioSelection)>,
    /// Deferred manga-video audio switches keyed by image-list index.
    pub(crate) pending_manga_audio_track_switches: HashMap<usize, (Instant, VideoAudioSelection)>,
    // ============ RESIZE STATE FIELDS ============
    /// Initial window outer position when resize started (in screen coordinates)
    pub(crate) resize_start_outer_pos: Option<egui::Pos2>,
    /// Initial window inner size when resize started
    pub(crate) resize_start_inner_size: Option<egui::Vec2>,
    /// Global screen cursor position when resize started (from Windows API GetCursorPos)
    pub(crate) resize_start_cursor_screen: Option<egui::Pos2>,
    /// Last commanded window size during resize (for stable content rendering)
    pub(crate) resize_last_size: Option<egui::Vec2>,
    /// Initial window outer position when a manual floating-window drag starts, in physical
    /// screen pixels (`GetCursorPos` units), so a mid-drag `pixels_per_point` change cannot
    /// leak into the drag delta.
    pub(crate) floating_drag_start_outer_pos: Option<egui::Pos2>,
    /// Global screen cursor position when a manual floating-window drag starts, in physical
    /// screen pixels (`GetCursorPos` units), to match `OuterPosition` after the conversion
    /// applied in `drag_floating_window_without_native_snap`.
    pub(crate) floating_drag_start_cursor_screen: Option<egui::Pos2>,
    /// True once the active floating-window drag has moved past the click deadzone so normal
    /// click/double-click tremor never jiggles the window.
    pub(crate) floating_drag_threshold_crossed: bool,
    /// When true, floating autosize is suppressed while zoomed media exceeds the viewport.
    /// Set by explicit user window drag/resize while in zoom-inside-window mode.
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
    /// L3-resident proxy of the zoom source for the current gesture (built once,
    /// dropped when the gesture ends or the source frame changes).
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
    /// Whether any animation or state change requires a repaint
    pub(crate) needs_repaint: bool,
    /// Last time there was any user activity or animation
    pub(crate) last_activity_time: Instant,
    /// Whether the viewer is in idle state (no animations, no user interaction)
    pub(crate) is_idle: bool,
    /// Idle repaint interval counter - skip unnecessary repaints when truly idle
    pub(crate) idle_frame_skip_counter: u32,

    /// Rolling runtime metrics used for perf diagnostics.
    pub(crate) perf_metrics: PerfMetrics,

    // ============ FPS DEBUG OVERLAY ============
    /// Last time we recorded a frame (for FPS calculation)
    pub(crate) fps_last_frame_at: Instant,
    /// Last time the app rendered an actively-updating frame.
    pub(crate) fps_last_active_frame_at: Instant,
    /// Whether the previous frame represented active rendering work.
    pub(crate) fps_last_frame_was_active: bool,
    /// Exponentially-smoothed FPS value
    pub(crate) fps_smoothed: f32,
    /// Most recent frame delta time in seconds
    pub(crate) fps_last_dt_s: f32,
    /// Throttled FPS value shown by the overlay.
    pub(crate) fps_overlay_smoothed: f32,
    /// Throttled frame delta shown by the overlay.
    pub(crate) fps_overlay_last_dt_s: f32,
    /// Last time we refreshed overlay FPS numbers.
    pub(crate) fps_overlay_last_update_at: Instant,
    /// Active monitor refresh rate used to keep FPS overlay & scroll physics vsync-aware.
    pub(crate) fps_display_refresh_hz: Option<f32>,
    /// Last time the active window's monitor refresh rate was queried.
    pub(crate) last_monitor_refresh_hz_check_at: Instant,
    /// Last HWND used for monitor refresh-rate lookup.
    pub(crate) last_monitor_refresh_hz_hwnd: isize,

    /// Whether the update chip's dialog is on screen.
    pub(crate) update_dialog_open: bool,
    /// Whether the manual check in Settings is waiting for its result to be reported.
    pub(crate) pending_manual_update_check: bool,

    /// CJK font bytes loaded from the system, kept so a subtitle font change can rebuild the
    /// whole egui font set without losing them. `None` until the first load is requested.
    pub(crate) windows_cjk_font_data: Option<Vec<(String, Arc<egui::FontData>)>>,
    /// Pending background load for Windows CJK font bytes.
    pub(crate) pending_windows_cjk_font_load:
        Option<crossbeam_channel::Receiver<Vec<(String, Vec<u8>)>>>,
    /// System subtitle font bytes for the family they were loaded for; the inner `None`
    /// records a family whose font files are missing, so it is not retried every frame.
    pub(crate) subtitle_font_data: Option<(SubtitleFontFamily, Option<SubtitleFontData>)>,
    /// Pending background load for one subtitle family.
    pub(crate) pending_subtitle_font_load: Option<(
        SubtitleFontFamily,
        crossbeam_channel::Receiver<Option<SubtitleFontData>>,
    )>,
    /// `(subtitle family, CJK font count, system face loaded)` currently installed in egui, so
    /// the font set is rebuilt only when one of them changes.
    pub(crate) installed_font_set: Option<(SubtitleFontFamily, usize, bool)>,
    /// Pending background metadata probe for title-bar file size text.
    pub(crate) pending_file_size_probe:
        Option<crossbeam_channel::Receiver<(PathBuf, Option<String>)>>,
    /// Path associated with `pending_file_size_probe`.
    pub(crate) pending_file_size_probe_path: Option<PathBuf>,
    /// Cached file-size label for the currently displayed path.
    pub(crate) current_file_size_label: Option<String>,
    /// Path associated with `current_file_size_label`.
    pub(crate) current_file_size_label_path: Option<PathBuf>,

    /// Whether GStreamer has been initialized (deferred until first video load)
    pub(crate) gstreamer_initialized: bool,

    /// Keep the window hidden until we've applied initial layout.
    /// This prevents the default empty window flashing for a few milliseconds on startup.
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
    /// Exact masonry image-list snapshot captured when entering solo fullscreen from masonry.
    /// Restored from RAM before fullscreen -> masonry return so cached layout signatures still match.
    pub(crate) strip_return_masonry_list_snapshot: Option<Vec<PathBuf>>,
    /// Full masonry mode session snapshot used to preserve layout across temporary mode switches.
    pub(crate) masonry_mode_session_snapshot: Option<MasonryModeSessionSnapshot>,
    /// True while solo fullscreen is keeping masonry caches alive for potential middle-click return.
    pub(crate) strip_return_preserve_masonry_cache: bool,
    /// Image-list signature whose masonry runtime cache must stay resident across mode switches.
    pub(crate) masonry_runtime_cache_signature: u64,
    /// User-selected masonry density (items per row), controlled by slider.
    pub(crate) masonry_items_per_row: usize,
    /// Whether the manga mode toggle button should be shown (on hover bottom-right)
    pub(crate) show_manga_toggle: bool,
    /// Pointer position that triggered the last mode switch. While the pointer still sits
    /// there, the bottom overlays stay down: a switch must not reveal them on its own.
    pub(crate) bottom_overlays_reveal_anchor: Option<egui::Pos2>,
    /// Time when manga toggle was last shown (for auto-hide)
    pub(crate) manga_toggle_show_time: Instant,

    /// Whether the manga zoom bar should be shown (on hover bottom-right)
    pub(crate) show_manga_zoom_bar: bool,
    /// Time when manga zoom bar was last shown (for auto-hide)
    pub(crate) manga_zoom_bar_show_time: Instant,
    /// Whether the plus button is being held
    pub(crate) manga_zoom_plus_held: bool,
    /// Whether the minus button is being held
    pub(crate) manga_zoom_minus_held: bool,
    /// Time when zoom button hold started (for acceleration)
    pub(crate) manga_zoom_hold_start: Instant,
    /// Vertical scroll offset for manga mode (in pixels)
    pub(crate) manga_scroll_offset: f32,
    /// Target scroll offset for smooth scrolling animation
    pub(crate) manga_scroll_target: f32,
    /// Scroll velocity for momentum scrolling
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
    /// Timestamp of the most recent mouse-wheel scroll input in strip/masonry mode.
    pub(crate) last_manga_wheel_input_at: Option<Instant>,
    /// High-performance parallel image loader for manga mode
    pub(crate) manga_loader: Option<MangaLoader>,
    /// Signature of the image list currently represented by `manga_loader.dimension_cache`.
    pub(crate) manga_dimension_cache_list_signature: u64,
    /// In-memory per-folder masonry metadata snapshots (path -> dimensions/media kind),
    /// kept across folder switches until process exit under a global RAM cap.
    pub(crate) masonry_folder_metadata_ram_cache: MasonryFolderMetadataRamCache,
    /// When non-zero and equal to `image_list_signature`, masonry dimension updates from
    /// async probes/decodes are ignored to keep layout geometry stable.
    pub(crate) masonry_authoritative_dimension_signature: u64,
    /// Folder key backing the active authoritative masonry-dimension snapshot.
    pub(crate) masonry_authoritative_dimension_folder: Option<PathBuf>,
    /// LRU texture cache for manga mode
    pub(crate) manga_texture_cache: MangaTextureCache,
    /// Decoded-image mailbox drained on the UI thread so visible uploads can win over speculative ones.
    pub(crate) manga_decoded_mailbox: VecDeque<DecodedImage>,
    /// Whether the scrollbar is being dragged
    pub(crate) manga_scrollbar_dragging: bool,
    /// Most recent time the masonry scrollbar thumb actually moved.
    pub(crate) masonry_scrollbar_last_motion_at: Option<Instant>,
    /// Most recent time masonry autoscroll actually moved the viewport.
    pub(crate) masonry_autoscroll_last_motion_at: Option<Instant>,
    /// Browser-style autoscroll mode state for manga strip layouts.
    pub(crate) manga_autoscroll_active: bool,
    /// Anchor point where middle-click autoscroll was activated.
    pub(crate) manga_autoscroll_anchor: Option<egui::Pos2>,
    /// True when the current autoscroll session was started by a middle-button press.
    pub(crate) manga_autoscroll_middle_hold_tracking: bool,
    /// Latched once middle button remains held beyond the initial press frame.
    /// When latched, releasing middle click cancels autoscroll.
    pub(crate) manga_autoscroll_cancel_on_middle_release: bool,
    /// Timestamp when a middle-click started an autoscroll session.
    pub(crate) manga_autoscroll_middle_hold_started_at: Option<Instant>,
    /// Horizontal velocity used for smooth shift+wheel panning in strip/masonry layouts.
    pub(crate) manga_shift_wheel_pan_velocity_x: f32,
    /// Fractional wheel-tick backlog for discrete scroll-bound actions in solo mode:
    /// whole ticks fire once each, sub-tick remainders carry over between frames.
    pub(crate) solo_scroll_tick_accumulator: f32,
    /// Horizontal twin of `solo_scroll_tick_accumulator` for `scroll_left/right` bindings.
    pub(crate) solo_scroll_tick_accumulator_x: f32,

    /// Cached total height of all pages in manga mode for the current zoom/screen height.
    /// This avoids an O(n) scan on every scroll tick for large folders.
    pub(crate) manga_total_height_cache: f32,
    pub(crate) manga_total_height_cache_zoom: f32,
    pub(crate) manga_total_height_cache_screen_y: f32,
    pub(crate) manga_total_height_cache_len: usize,
    pub(crate) manga_total_height_cache_valid: bool,

    /// Cached cumulative Y offsets for manga pages.
    ///
    /// When valid: `manga_layout_offsets.len() == image_list.len() + 1` and
    /// page `i` spans `offsets[i]..offsets[i+1]` in absolute strip coordinates.
    pub(crate) manga_layout_offsets: Vec<f32>,
    /// Spatial index for long-strip page bounds.
    pub(crate) manga_strip_spatial_index: Option<MangaSpatialIndex>,

    /// Cached per-item layout for masonry mode (absolute strip coordinates).
    pub(crate) masonry_layout_items: Vec<MasonryItemLayout>,
    /// Spatial index for masonry item bounds.
    pub(crate) masonry_spatial_index: Option<MangaSpatialIndex>,
    /// Cached total height for masonry mode.
    pub(crate) masonry_layout_total_height: f32,
    pub(crate) masonry_layout_screen_x: f32,
    pub(crate) masonry_layout_items_per_row: usize,
    pub(crate) masonry_layout_len: usize,
    pub(crate) masonry_layout_list_signature: u64,
    pub(crate) masonry_layout_valid: bool,
    /// Whether the cached masonry layout was built for Gallery (`true`) or Masonry (`false`).
    pub(crate) masonry_layout_is_gallery: bool,
    /// Dimension/layout updates received while masonry navigation is active.
    /// These are applied once motion settles to avoid repeated expensive relayouts.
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
    /// True when the previous frame's update ran under VSync immediate pacing (used for upload
    /// SwapBuffers stall backoff without falsely counting 16ms/66ms intentional sleep timers).
    pub(crate) manga_last_upload_vsync_paced: bool,
    /// Last timestamp when vertical-scroll / pan / zoom navigation was active.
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

    /// Whether startup metadata pre-scan is active for masonry mode.
    pub(crate) masonry_metadata_preload_active: bool,
    /// Total number of items to scan for metadata.
    pub(crate) masonry_metadata_preload_total: usize,
    /// Number of items with dimensions already resolved.
    pub(crate) masonry_metadata_preload_loaded: usize,
    /// Cursor used to warm remaining masonry dimensions progressively in the background.
    pub(crate) masonry_metadata_preload_cursor: usize,
    /// Image-list signature paired with the current masonry metadata warm-up state.
    pub(crate) masonry_metadata_preload_list_signature: u64,
    /// Item to restore once startup metadata warmup finishes rebuilding the masonry layout.
    pub(crate) masonry_metadata_preload_restore_index: Option<usize>,
    /// Keep the warmup overlay visible briefly so fast scans still show progress feedback.
    pub(crate) masonry_metadata_preload_overlay_hold_until: Option<Instant>,
    /// Defer first warm-up tick so folder travel can paint destination + overlay first.
    pub(crate) masonry_metadata_preload_defer_first_tick: bool,
    /// Timestamp when masonry metadata warm-up last stopped making progress.
    pub(crate) masonry_metadata_preload_stall_since: Option<Instant>,
    /// Deferred folder-travel restore payload applied after masonry metadata warmup completes.
    pub(crate) pending_masonry_folder_travel_restore: Option<(usize, f32)>,
    /// True if masonry was actively scrolling/panning/zooming on the previous frame.
    pub(crate) masonry_navigation_was_active: bool,
    /// Earliest time when a post-navigation visible-quality refinement pass may begin.
    pub(crate) masonry_quality_refine_due_at: Option<Instant>,
    /// Remaining frames for the post-navigation visible-quality refinement pass.
    pub(crate) masonry_quality_refine_frames_remaining: u8,

    /// Cooldown frames before updating preload queue (prevents cache churn during rapid navigation)
    pub(crate) manga_preload_cooldown: u32,
    /// Last frame when preload queue was updated (throttle updates)
    pub(crate) manga_last_preload_update: std::time::Instant,
    /// Last strip background placeholder tick while focused video playback is active.
    pub(crate) manga_last_strip_playback_background_tick: std::time::Instant,
    /// Last scroll position for detecting large jumps
    pub(crate) manga_last_scroll_position: f32,
    /// Adaptive target cache capacity for manga/masonry textures.
    pub(crate) manga_cache_target_capacity: usize,
    /// Dynamic target texture side used for preload/retry requests.
    pub(crate) manga_target_texture_side: u32,
    /// Visible item still needs a request while nothing is in flight; keeps the pump alive
    /// without pointer input (backlog counters only report in-flight work).
    pub(crate) manga_demand_outstanding: bool,
    /// Earliest time the stalled (zero in-flight) preload pump may run again.
    pub(crate) manga_demand_pump_at: Instant,
    /// Visible index with no cached texture while the loader may still call it satisfied.
    pub(crate) manga_texture_missing_since: HashMap<usize, Instant>,
    /// Placeholder-spinner budget left in the current frame.
    pub(crate) manga_placeholder_spinners_left: usize,
    /// Per-frame GPU upload budget left for lazy vertical tiles.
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
    /// First-seen instant per pending dimension probe, for stale probe eviction.
    pub(crate) manga_pending_probe_since: HashMap<usize, Instant>,
    /// Earliest time the next stale in-flight/dimension-probe scan may run.
    pub(crate) manga_stale_scan_at: Instant,
    /// Adaptive decoded-upload batch size used by manga texture uploads.
    pub(crate) manga_upload_batch_limit: usize,
    /// Visible-set signature the decode queue was last re-keyed from, so the frame-path screen
    /// sync only runs when the viewport actually changed.
    pub(crate) manga_screen_priority_signature: (u64, usize, bool, bool),
    /// Last sampled number of visible media tiles in manga mode.
    pub(crate) manga_visible_indices_last: usize,
    /// Last sampled long-strip viewport coverage expressed as visible-page equivalents.
    pub(crate) manga_visible_strip_equivalent_last: f32,
    /// Peak sampled number of visible media tiles in manga mode.
    pub(crate) manga_visible_indices_peak: usize,
    /// Peak background request queue depth while in manga mode.
    pub(crate) manga_pending_loads_peak: usize,
    /// Peak decoded-result queue depth while in manga mode.
    pub(crate) manga_pending_decoded_peak: usize,
    /// First time a visible item was observed without an uploaded texture.
    pub(crate) manga_ttv_pending: HashMap<usize, Instant>,
    /// Recent time-to-visible samples for manga/masonry (milliseconds).
    pub(crate) manga_ttv_samples_ms: VecDeque<f32>,
    /// Track if left arrow was down last frame (to detect hold vs single tap)
    pub(crate) manga_arrow_left_was_down: bool,
    /// Track if right arrow was down last frame (to detect hold vs single tap)
    pub(crate) manga_arrow_right_was_down: bool,
    /// Next repeat deadline while holding a mouse-bound previous-image action in solo mode.
    pub(crate) prev_image_mouse_repeat_at: Option<Instant>,
    /// Next repeat deadline while holding a mouse-bound next-image action in solo mode.
    pub(crate) next_image_mouse_repeat_at: Option<Instant>,
    /// Solo fullscreen navigation momentum used to bias neighbor preload direction.
    pub(crate) solo_preload_momentum: SoloPreloadMomentum,
    /// Expiry timestamp for solo fullscreen preload momentum.
    pub(crate) solo_preload_momentum_until: Option<Instant>,
    /// Inputs the last submitted solo probe window was built from; an unchanged window is
    /// not rebuilt on every frame.
    pub(crate) solo_probe_window_signature: u64,
    /// When that window was last submitted, so a dropped batch can retry.
    pub(crate) solo_probe_window_at: Option<Instant>,
    /// A dimension probe finished: rebuild the neighbor window once the active batch drains.
    pub(crate) solo_probe_reschedule_pending: bool,
    /// Bumped whenever a solo texture cache entry is added or removed: the neighbour
    /// preload pass only has new work to do when this changes.
    pub(crate) solo_texture_cache_generation: u64,
    /// Inputs of the last neighbour texture preload pass, and when it ran.
    pub(crate) solo_preload_window_signature: u64,
    pub(crate) solo_preload_window_at: Option<Instant>,
    /// Next repeat deadline while holding a mouse-bound previous-image action in long-strip mode.
    pub(crate) manga_prev_image_mouse_repeat_at: Option<Instant>,
    /// Next repeat deadline while holding a mouse-bound next-image action in long-strip mode.
    pub(crate) manga_next_image_mouse_repeat_at: Option<Instant>,

    // ============ MANGA VIDEO PLAYBACK FIELDS ============
    /// Video players for manga mode, keyed by image list index.
    /// Only the focused video is actively playing; others are paused or not yet created.
    pub(crate) manga_video_players: HashMap<usize, VideoPlayer>,
    /// Path paired with each manga video player. Prevents index reuse from controlling the wrong decoder.
    pub(crate) manga_video_player_paths: HashMap<usize, PathBuf>,
    /// RAM-only last known playback position (seconds) for previewed videos.
    /// Entries are kept only while the corresponding item remains visible.
    pub(crate) manga_video_preview_resume_secs: HashMap<usize, f64>,
    /// Path-keyed preview playback positions survive temporary index churn while
    /// switching between strip/masonry previews and solo video playback.
    pub(crate) manga_video_preview_resume_by_path: HashMap<PathBuf, f64>,
    /// Video textures for manga mode, keyed by image list index.
    /// Stores the latest frame texture for RGBA / fallback videos.
    pub(crate) manga_video_textures: HashMap<usize, (egui::TextureHandle, u32, u32)>,
    /// Active GPU video shader backend and dimensions (`VideoSurfaceKey::Manga(idx)`) keyed by list index.
    pub(crate) manga_video_gpu_surfaces:
        HashMap<usize, (crate::wgpu_shaders::GpuVideoSurfaceKind, u32, u32)>,
    /// Path paired with each live manga video texture. Index-only ownership is
    /// unsafe during strip/fullscreen/strip churn because list slots can be reused.
    pub(crate) manga_video_texture_paths: HashMap<usize, PathBuf>,
    /// Monotonic last-used stamp for each resident manga video texture / GPU surface (LRU eviction).
    pub(crate) manga_video_texture_last_used: HashMap<usize, u64>,
    /// Monotonic clock incremented whenever a manga video tile texture is uploaded, installed, or focused.
    pub(crate) manga_video_texture_use_clock: u64,
    /// Videos that failed focused playback startup, with the failure time so the memo expires.
    pub(crate) manga_video_failed: HashMap<usize, Instant>,
    /// Rate-limits the "control queue refused play" diag line.
    pub(crate) last_video_play_refused_log: Option<Instant>,
    /// Index of the currently focused (playing) video in manga mode.
    /// Only one video plays at a time; all others are paused.
    pub(crate) manga_focused_video_index: Option<usize>,
    /// `stream_time` PTS of the focused manga tile's frame last uploaded, with the tile index
    /// it belongs to: the overlay stays locked to the texture on screen across seeks. `None`
    /// falls back to the player's displayed position.
    pub(crate) manga_focused_video_frame_pts: Option<(usize, Duration)>,
    /// Index of a newly prerolled focused manga video whose `play_async()` is deferred until
    /// the frame after its initial frame 0 has been uploaded, painted, and presented.
    pub(crate) manga_video_pending_play_after_paint: Option<usize>,
    /// Per-hover forensic trace budget populated only when `RIV_DIAG=1`:
    /// `(index, arrived_at, frames_logged, last_pts)`.
    pub(crate) diag_hover_trace: Option<(usize, Instant, u8, Option<Duration>)>,
    /// Hovered media index in masonry mode, updated from pointer position.
    /// Drives hover autoplay (videos and animated images) and masonry hover zoom/LOD.
    pub(crate) manga_hovered_media_index: Option<usize>,
    /// Earliest time when masonry hover autoplay is allowed to resume.
    /// Extended while user is actively scrolling/panning/zooming/autoscrolling.
    pub(crate) manga_hover_autoplay_resume_at: Instant,
    /// Maximum number of video players to keep alive in manga mode.
    /// Beyond this, the furthest-from-view players are disposed.
    pub(crate) manga_max_video_players: usize,
    /// Animated images (GIFs) for manga mode, keyed by image list index.
    /// These hold the LoadedImage with all frames for animation updates.
    pub(crate) manga_animated_images: HashMap<usize, LoadedImage>,
    /// Index of the currently focused animated image in manga mode.
    /// Only this item is allowed to animate/stream at a time.
    pub(crate) manga_focused_anim_index: Option<usize>,
    /// Media indices whose file could not produce a drawable texture, with the file they failed
    /// at. The tile paints an X and issues no further decode requests; a different path at the
    /// same index, or a rewrite of the file (stamp change), clears the mark.
    pub(crate) manga_unloadable_media: HashMap<usize, (PathBuf, Option<FileStamp>)>,
    /// When the unloadable marks above were last re-stamped (`stat` each, throttled).
    pub(crate) manga_unloadable_recheck_at: Instant,

    // ============ GIF PLAYBACK CONTROL FIELDS ============
    /// Whether the current GIF animation is paused (for non-manga mode)
    pub(crate) gif_paused: bool,
    /// Whether user is seeking the GIF (dragging seek bar)
    pub(crate) gif_seeking: bool,
    /// Preview frame index while seeking GIF
    pub(crate) gif_seek_preview_frame: Option<usize>,
    /// Optional playback FPS override for animated WebP/GIF media.
    /// `None` keeps native per-frame timing.
    pub(crate) webp_fps_override: Option<u32>,
    /// Custom FPS value used when custom mode is selected.
    pub(crate) webp_custom_fps: u32,
    /// Manual text input state for animated-image FPS popup.
    pub(crate) webp_custom_fps_input: String,
    /// Whether to show the custom FPS slider in the animated-image controls bar.
    pub(crate) webp_show_custom_fps_slider: bool,
    /// Tracks which animated media path initialized the current custom FPS value.
    pub(crate) webp_fps_custom_media_path: Option<PathBuf>,
    /// Fast memoized WEBP animation probes for strip/masonry placeholder overlays.
    pub(crate) animation_probe_cache: HashMap<PathBuf, (FileStamp, bool)>,

    // ============ BACKGROUND ANIMATION STREAMING ============
    /// Receiver that yields individual `ImageFrame`s as they are decoded on a
    /// background thread (non-manga mode).  Frames are appended to `self.image`
    /// progressively so the animation can start playing immediately.
    pub(crate) anim_stream_rx: Option<crossbeam_channel::Receiver<ImageFrame>>,
    /// Path of the image currently being streamed.
    pub(crate) anim_stream_path: Option<PathBuf>,
    /// `true` once the background decoder has finished (sender dropped).
    pub(crate) anim_stream_done: bool,
    /// Stabilized frame count for the GIF/WebP seekbar while streaming.
    pub(crate) anim_seekbar_total_frames: Option<usize>,
    /// Solo frame to jump to once the stream reaches it (the frame the manga placeholder
    /// was parked at), mirroring video preview resume into Solo.
    pub(crate) anim_resume_pending: Option<usize>,
    /// Focused strip animation captured for Solo entry (see PendingAnimHandoff).
    pub(crate) pending_solo_anim_handoff: Option<PendingAnimHandoff>,
    /// Background Solo-resolution re-stream after a handoff: frames collect here until
    /// the buffer covers the playhead, then swap into `self.image` wholesale.
    pub(crate) anim_upgrade_rx: Option<crossbeam_channel::Receiver<ImageFrame>>,
    pub(crate) anim_upgrade_frames: Vec<ImageFrame>,
    pub(crate) anim_upgrade_ended: bool,

    /// Per-index streaming receivers for manga mode animated WebPs.
    /// Multiple animations can stream in parallel (one per visible animated item).
    pub(crate) manga_anim_streams: HashMap<usize, crossbeam_channel::Receiver<ImageFrame>>,
    /// Tracks which manga animated-image entries still have frames incoming.
    /// `true` = still streaming, `false` = done.
    pub(crate) manga_anim_stream_done: HashMap<usize, bool>,
    /// Set of manga indices that were attempted and confirmed non-animated or
    /// failed to decode, so we don't retry them forever.
    pub(crate) manga_anim_failed: HashSet<usize>,
    /// Stabilized frame count for manga seekbars while streaming.
    pub(crate) manga_anim_seekbar_total_frames: HashMap<usize, usize>,
    /// Frame each animated image was parked at (by path, like video preview resume): the
    /// tile keeps showing that frame as its placeholder and playback resumes from it.
    pub(crate) manga_anim_resume_by_path: HashMap<PathBuf, usize>,
    /// In-flight asynchronous preparations of focused animated images (first frame or
    /// windowed load on a worker). Scrolling never waits on these; the tile keeps showing
    /// its thumbnail until the prep lands.
    pub(crate) manga_anim_preps: HashMap<usize, crossbeam_channel::Receiver<MangaAnimPrepResult>>,
    /// When the current focused animated index first became focused (hover/center
    /// stability timer for the anim_hover_delay_ms debounce; any scroll source that
    /// churns focus resets it).
    pub(crate) manga_anim_focus_since: Option<(usize, Instant)>,
    /// Parked animated indices whose current frame still needs uploading into the tile
    /// texture slot (e.g. frames transferred back from Solo).
    pub(crate) manga_anim_placeholder_uploads: HashSet<usize>,
    /// Whether a keyboard scroll binding (pan/page keys for the current layout) was
    /// physically held at the last animated-texture update. Animation prep holds only
    /// for this — mouse scrolling/hovering never delays a placeholder's playback.
    pub(crate) manga_anim_keyboard_nav_held: bool,

    // ============ MANGA VIDEO CONTROLS FIELDS ============
    /// Whether seeking is active in manga mode video controls
    pub(crate) manga_video_seeking: bool,
    /// Preview fraction for manga video seekbar
    pub(crate) manga_video_seek_preview_fraction: Option<f32>,
    /// Last fraction actually sent to the focused manga video during an active drag.
    pub(crate) manga_video_seek_last_requested_fraction: Option<f32>,
    /// Whether the manga video was playing when seek started
    pub(crate) manga_video_seek_was_playing: bool,
    /// Last seek sent time for manga video (rate limiting)
    pub(crate) manga_video_last_seek_sent: Instant,
    /// Whether volume dragging is active in manga video controls
    pub(crate) manga_video_volume_dragging: bool,
    /// User-chosen mute state for manga mode videos (persists across video changes)
    /// None means use config default, Some(bool) means user has explicitly set it
    pub(crate) manga_video_user_muted: Option<bool>,
    /// User-chosen volume for manga mode videos (persists across video changes)
    pub(crate) manga_video_user_volume: Option<f64>,

    // ============ SINGLE INSTANCE FIELDS ============
    /// Receiver for file paths from secondary instances (single-instance mode)
    #[cfg(target_os = "windows")]
    pub(crate) file_receiver: Option<FileReceiver>,
}

/// Apply the decoder-rank preferences from the configuration BEFORE any GStreamer
/// initialization can happen (GST_PLUGIN_FEATURE_RANK is only consulted during
/// `gst::init()`, so a late application is silently ignored).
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
    // Store the GStreamer decoder preference without probing GStreamer DLLs on image startup;
    // `apply_pending_decoder_preference_before_gst_init()` applies it right before `gst::init()`.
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

        // Apply the decoder-rank preferences BEFORE anything can call gst::init().
        // GST_PLUGIN_FEATURE_RANK is only read while GStreamer initializes, so applying
        // it lazily inside VideoPlayer::new (after probe workers may already have run
        // gst::init) silently disables the whole hardware-preference system — including
        // the d3d12av1dec stability demotion that prevents AV1 pipeline hangs.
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
            // A test viewer must never write a preset: `Drop` flushes this flag straight to
            // `config.save()`, which would overwrite the user's live preset with whatever the
            // test mutated in memory. The sandboxed config dir in `app_dirs` is the second line
            // of defence; this one stops the write from being requested at all.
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

    /// Drawn window-button size in the title bar, and the gap the cluster keeps at its right edge.
    /// `title_bar_buttons_pointer_zone` derives the drag-handle boundary from these, so the strip
    /// where a press cannot move the window is exactly as wide as the buttons it protects.
    pub(crate) const TITLE_BAR_BUTTON_SIZE: egui::Vec2 = egui::vec2(32.0, 32.0);

    pub(crate) const TITLE_BAR_BUTTON_TRAILING_GAP: f32 = 2.0;

    pub(crate) const TITLE_BAR_BUTTON_LEAD_PADDING: f32 = 5.0;

    pub(crate) const BOTTOM_RIGHT_OVERLAY_MARGIN: f32 = 16.0;

    pub(crate) const BOTTOM_RIGHT_OVERLAY_SCROLLBAR_PADDING: f32 = 35.0;

    pub(crate) const MANGA_HUD_PANEL_WIDTH: f32 = 224.0;

    /// Lucide box for the transport icons. The SVG grid is 24px, so a 16px box
    /// keeps their stroke weight in line with the drawn transport glyphs.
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

    /// Preload-pass pacing while the viewport is moving. The pass is what discovers tiles the
    /// previous window did not contain, so during a fling it runs per frame; the screen-priority
    /// queue keeps the order, the pass only has to keep the window populated.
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

    /// How often the unloadable-media marks are re-stamped. The X card must go away when the
    /// user fixes the file, but a broken file must not cost a `stat` every frame.
    pub(crate) const UNLOADABLE_STAMP_RECHECK: Duration = Duration::from_secs(5);

    /// One "control queue refused play" diag line per this interval.
    pub(crate) const MANGA_VIDEO_PLAY_REFUSED_LOG_INTERVAL: Duration = Duration::from_secs(1);

    /// Maximum number of paused/live manga video textures & GPU surfaces kept resident across
    /// offscreen scrolling before oldest offscreen entries are LRU-evicted.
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

    /// Off screen for this long is far enough away to drop the pending decode. The card is
    /// re-requested the moment it is painted again, so the cost is one decode later, not a
    /// thumbnail that never appears.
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
